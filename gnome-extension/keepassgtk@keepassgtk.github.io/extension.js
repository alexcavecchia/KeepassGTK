// KeepassGTK GNOME Shell integration.
//
// The application owns io.github.keepassgtk.KeepassGTK.Quick while it is
// running. Watching that bus name gives us the three states:
//
//   name absent            -> disabled (application not loaded)
//   name present, DB locked -> locked
//   name present, DB open   -> unlocked
//
// The state is exposed twice: as a Quick Settings toggle and as the symbolic
// icon in the System Status Area (the same icons the legacy tray uses), so the
// application can stay in the background without a second tray icon.

import GObject from 'gi://GObject';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {QuickMenuToggle, SystemIndicator} from 'resource:///org/gnome/shell/ui/quickSettings.js';

const BUS_NAME = 'io.github.keepassgtk.KeepassGTK.Quick';
const OBJECT_PATH = '/io/github/keepassgtk/KeepassGTK/Quick';
const INTERFACE = BUS_NAME;
const DESKTOP_ID = 'io.github.keepassgtk.KeepassGTK.desktop';

const COLOR_ICON = {
    unlocked: 'changes-allow-symbolic',
    locked: 'changes-prevent-symbolic',
    disabled: 'dialog-password-symbolic',
};

const KeepassToggle = GObject.registerClass(
class KeepassToggle extends QuickMenuToggle {
    _init() {
        super._init({
            title: 'KeepassGTK',
            subtitle: 'Not running',
            iconName: COLOR_ICON.disabled,
            toggleMode: false,
        });

        this._state = 'disabled';
        this._statusIcon = null;
        this._watchId = 0;
        this._proxy = null;
        this._signalId = 0;
        this._pollId = 0;
        this._token = 0;
        this._refreshing = false;
        this._showWhenReady = false;
        this._launchTimeoutId = 0;
        this._destroyed = false;

        this._buildMenu();
        this._applyState('disabled');

        this.connect('clicked', () => {
            if (this._state === 'disabled')
                this._launch();
            else
                this._call('ShowWindow');
        });

        this._watchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            () => this._onAppeared(),
            () => this._onVanished());
    }

    _buildMenu() {
        this.menu.setHeader(COLOR_ICON.disabled, 'KeepassGTK', 'Not running');

        this._startItem = new PopupMenu.PopupMenuItem('Start KeepassGTK');
        this._startItem.connect('activate', () => this._launch());
        this.menu.addMenuItem(this._startItem);

        this._showItem = new PopupMenu.PopupMenuItem('Show Window');
        this._showItem.connect('activate', () => this._call('ShowWindow'));
        this.menu.addMenuItem(this._showItem);

        this._unlockItem = new PopupMenu.PopupMenuItem('Unlock Database');
        this._unlockItem.connect('activate', () => this._call('Unlock'));
        this.menu.addMenuItem(this._unlockItem);

        this._lockItem = new PopupMenu.PopupMenuItem('Lock Database');
        this._lockItem.connect('activate', () => this._call('Lock'));
        this.menu.addMenuItem(this._lockItem);

        this._separator = new PopupMenu.PopupSeparatorMenuItem();
        this.menu.addMenuItem(this._separator);

        this._quitItem = new PopupMenu.PopupMenuItem('Quit KeepassGTK');
        this._quitItem.connect('activate', () => this._call('Quit'));
        this.menu.addMenuItem(this._quitItem);
    }

    _applyState(state) {
        if (this._destroyed)
            return;

        this._state = state;

        if (state === 'unlocked') {
            this.checked = true;
            this.iconName = COLOR_ICON.unlocked;
            this.subtitle = 'Unlocked';
            this.opacity = 255;
        } else if (state === 'locked') {
            this.checked = false;
            this.iconName = COLOR_ICON.locked;
            this.subtitle = 'Locked';
            this.opacity = 255;
        } else {
            this.checked = false;
            this.iconName = COLOR_ICON.disabled;
            this.subtitle = 'Not running';
            this.opacity = 150;
        }

        this.menu.setHeader(this.iconName, 'KeepassGTK', this.subtitle);

        const running = state !== 'disabled';
        this._startItem.visible = !running;
        this._showItem.visible = running;
        this._unlockItem.visible = state === 'locked';
        this._lockItem.visible = state === 'unlocked';
        this._separator.visible = running;
        this._quitItem.visible = running;

        this._syncStatusIcon();
    }

    // Called by the indicator once the System Status Area icon exists. The
    // toggle is constructed (and applies its initial state) before that.
    bindStatusIcon(icon) {
        this._statusIcon = icon;
        this._syncStatusIcon();
    }

    _syncStatusIcon() {
        if (!this._statusIcon)
            return;

        this._statusIcon.icon_name =
            COLOR_ICON[this._state] ?? COLOR_ICON.disabled;
        this._statusIcon.tooltip_text = `KeepassGTK — ${this.subtitle}`;
        // The icon is only meaningful while the application owns the bus name.
        this._statusIcon.visible = this._state !== 'disabled';
    }

    _onAppeared() {
        this._stopProxy();
        const token = ++this._token;

        Gio.DBusProxy.new_for_bus(
            Gio.BusType.SESSION,
            Gio.DBusProxyFlags.NONE,
            null,
            BUS_NAME,
            OBJECT_PATH,
            INTERFACE,
            null,
            (source, res) => {
                if (token !== this._token || this._destroyed)
                    return;

                let proxy;
                try {
                    proxy = Gio.DBusProxy.new_for_bus_finish(res);
                } catch (e) {
                    logError(e, 'KeepassGTK: could not create D-Bus proxy');
                    this._applyState('disabled');
                    return;
                }

                this._proxy = proxy;
                this._signalId = Gio.DBus.session.signal_subscribe(
                    BUS_NAME,
                    INTERFACE,
                    'StateChanged',
                    OBJECT_PATH,
                    null,
                    Gio.DBusSignalFlags.NONE,
                    (_conn, _sender, _path, _iface, _signal, params) => {
                        const [state] = params.deep_unpack();
                        if (state)
                            this._applyState(state);
                    });

                // `StateChanged` covers transitions; this poll is only a safety
                // net for signals lost while the extension was connecting.
                this._pollId = GLib.timeout_add_seconds(
                    GLib.PRIORITY_DEFAULT, 5, () => {
                        this._refreshState();
                        return GLib.SOURCE_CONTINUE;
                    });

                this._refreshState();

                // The application may start minimized (tray-only); when it was
                // launched from this toggle we bring the unlock window forward.
                if (this._showWhenReady) {
                    this._showWhenReady = false;
                    this._call('ShowWindow');
                }
            });
    }

    _onVanished() {
        this._stopProxy();
        this._applyState('disabled');
    }

    _stopProxy() {
        this._token++;
        this._refreshing = false;

        if (this._pollId) {
            GLib.source_remove(this._pollId);
            this._pollId = 0;
        }
        if (this._signalId) {
            Gio.DBus.session.signal_unsubscribe(this._signalId);
            this._signalId = 0;
        }
        this._proxy = null;
    }

    _refreshState() {
        const proxy = this._proxy;
        if (!proxy) {
            this._applyState('disabled');
            return;
        }
        if (this._refreshing)
            return;

        this._refreshing = true;
        proxy.call('GetState', null, Gio.DBusCallFlags.NONE, 3000, null,
            (p, res) => {
                if (p !== this._proxy)
                    return;

                this._refreshing = false;
                if (this._destroyed)
                    return;

                try {
                    const [state] = p.call_finish(res).deep_unpack();
                    this._applyState(state ?? 'locked');
                } catch (e) {
                    // The application may be shutting down between the name
                    // watch and the call; the vanished callback settles it.
                    this._applyState('disabled');
                }
            });
    }

    _call(method) {
        const proxy = this._proxy;
        if (!proxy)
            return;

        proxy.call(method, null, Gio.DBusCallFlags.NONE, 5000, null,
            (p, res) => {
                if (this._destroyed)
                    return;
                try {
                    p.call_finish(res);
                } catch (e) {
                    logError(e, `KeepassGTK: ${method} failed`);
                }
            });
    }

    _launch() {
        if (this._proxy) {
            this._call('ShowWindow');
            return;
        }

        let appInfo = Gio.DesktopAppInfo.new(DESKTOP_ID);
        if (!appInfo) {
            appInfo = Gio.AppInfo.create_from_commandline(
                'keepassgtk', 'KeepassGTK',
                Gio.AppInfoCreateFlags.SUPPORTS_STARTUP_NOTIFICATION);
        }

        // The window appears once the bus name is claimed; ask for it then so a
        // tray-only start does not look like nothing happened. The timer clears
        // the flag if the launch fails without raising an error.
        this._showWhenReady = true;
        if (this._launchTimeoutId)
            GLib.source_remove(this._launchTimeoutId);
        this._launchTimeoutId = GLib.timeout_add_seconds(
            GLib.PRIORITY_DEFAULT, 15, () => {
                this._launchTimeoutId = 0;
                this._showWhenReady = false;
                return GLib.SOURCE_REMOVE;
            });

        try {
            appInfo.launch([], null);
        } catch (e) {
            this._showWhenReady = false;
            logError(e, 'KeepassGTK: could not launch the application');
        }
    }

    destroy() {
        this._destroyed = true;
        this._statusIcon = null;
        if (this._launchTimeoutId) {
            GLib.source_remove(this._launchTimeoutId);
            this._launchTimeoutId = 0;
        }
        if (this._watchId) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }
        this._stopProxy();
        super.destroy();
    }
});

const KeepassIndicator = GObject.registerClass(
class KeepassIndicator extends SystemIndicator {
    _init() {
        super._init();

        this._toggle = new KeepassToggle();

        // Icon shown in the System Status Area. `_addIndicator()` creates the
        // `system-status-icon` and keeps the container hidden while the icon
        // itself is invisible, so it disappears when the app is not running.
        this._statusIcon = this._addIndicator();
        this._statusIcon.accessible_name = 'KeepassGTK';
        this._statusIcon.visible = false;
        this._toggle.bindStatusIcon(this._statusIcon);

        this.quickSettingsItems.push(this._toggle);
    }

    destroy() {
        this._toggle?.destroy();
        this._toggle = null;
        this._statusIcon = null;
        super.destroy();
    }
});

export default class KeepassGTKExtension extends Extension {
    enable() {
        this._indicator = new KeepassIndicator();
        Main.panel.statusArea.quickSettings.addExternalIndicator(this._indicator);
    }

    disable() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
