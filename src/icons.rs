//! Icon name mapping for groups and entries, ported from GNOME Secrets
//! (`safe_element.py`). Icon identifiers stored in the database are translated
//! to themed icon names with a safe fallback.


/// Symbolic icon used for a group (trash groups use the trash icon).
pub fn group_icon(is_trash: bool) -> &'static str {
    if is_trash {
        "user-trash-symbolic"
    } else {
        "folder-symbolic"
    }
}

/// Symbolic icon for a KeePass icon identifier, with a safe fallback.
pub fn entry_icon(id: Option<usize>) -> &'static str {
    let id = id.unwrap_or(0);
    match id {
        0 => "dialog-password-symbolic",
        1 => "network-wired-symbolic",
        2 => "dialog-warning-symbolic",
        3 => "network-server-symbolic",
        4 => "document-edit-symbolic",
        5 => "media-view-subtitles-symbolic",
        6 => "application-x-addon-symbolic",
        7 => "notepad-symbolic",
        8 => "network-wired-symbolic",
        9 => "send-symbolic",
        10 => "text-x-generic-symbolic",
        11 => "camera-photo-symbolic",
        12 => "network-wireless-signal-excellent-symbolic",
        13 => "dialog-password-symbolic",
        14 => "colorimeter-colorhug-symbolic",
        15 => "scanner-symbolic",
        16 => "user-available-symbolic",
        17 => "media-optical-cd-audio-symbolic",
        18 => "video-display-symbolic",
        19 => "mail-unread-symbolic",
        20 => "settings-symbolic",
        21 => "edit-paste-symbolic",
        22 => "edit-paste-symbolic",
        23 => "display-with-window-symbolic",
        24 => "uninterruptible-power-supply-symbolic",
        25 => "mail-unread-symbolic",
        26 => "media-floppy-symbolic",
        27 => "drive-harddisk-symbolic",
        28 => "dialog-password-symbolic",
        29 => "airplane-mode-symbolic",
        30 => "terminal-symbolic",
        31 => "printer-symbolic",
        32 => "image-x-generic-symbolic",
        33 => "edit-select-all-symbolic",
        34 => "preferences-system-symbolic",
        35 => "network-workgroup-symbolic",
        36 => "dialog-password-symbolic",
        37 => "auth-fingerprint-symbolic",
        38 => "drive-harddisk-symbolic",
        39 => "document-open-recent-symbolic",
        40 => "system-search-symbolic",
        41 => "applications-games-symbolic",
        42 => "media-flash-symbolic",
        43 => "user-trash-symbolic",
        44 => "notepad-symbolic",
        45 => "edit-delete-symbolic",
        46 => "dialog-question-symbolic",
        47 => "package-x-generic-symbolic",
        48 => "folder-symbolic",
        49 => "folder-open-symbolic",
        50 => "document-open-symbolic",
        51 => "system-lock-screen-symbolic",
        52 => "rotation-locked-symbolic",
        53 => "object-select-symbolic",
        54 => "document-edit-symbolic",
        55 => "image-x-generic-symbolic",
        56 => "open-book-symbolic",
        57 => "view-list-symbolic",
        58 => "avatar-default-symbolic",
        59 => "applications-engineering-symbolic",
        60 => "go-home-symbolic",
        61 => "starred-symbolic",
        62 => "start-here-symbolic",
        63 => "dialog-password-symbolic",
        64 => "start-here-symbolic",
        65 => "open-book-symbolic",
        66 => "money-symbolic",
        67 => "application-certificate-symbolic",
        68 => "phone-apple-iphone-symbolic",
        _ => "dialog-password-symbolic",
    }
}

/// Maximum size, in pixels, used to render favicons.
pub const FAVICON_SIZE: i32 = 16;

/// Renders favicon bytes at no more than [`FAVICON_SIZE`] pixels.
///
/// `GtkImage`'s `pixel-size` only applies to named icons, so the texture is
/// first scaled into a 16x16 snapshot. A `GtkPicture` inside a scrolled window
/// was tried before, but it allocated the row space without painting anything.
pub fn favicon_widget(data: &[u8]) -> gtk4::Widget {
    use gtk4::prelude::*;

    let bytes = gtk4::glib::Bytes::from(data);
    let texture = match gtk4::gdk::Texture::from_bytes(&bytes) {
        Ok(texture) => texture,
        Err(_) => {
            let image = gtk4::Image::from_icon_name("image-x-generic-symbolic");
            image.set_pixel_size(FAVICON_SIZE);
            return image.upcast();
        }
    };

    let target = FAVICON_SIZE as f32;
    let width = texture.width() as f32;
    let height = texture.height() as f32;
    let scale = if width > 0.0 && height > 0.0 {
        (target / width).min(target / height)
    } else {
        1.0
    };
    let draw_width = width * scale;
    let draw_height = height * scale;
    let bounds = gtk4::graphene::Rect::new(
        (target - draw_width) / 2.0,
        (target - draw_height) / 2.0,
        draw_width,
        draw_height,
    );
    let snapshot = gtk4::Snapshot::new();
    snapshot.append_texture(&texture, &bounds);
    let size = gtk4::graphene::Size::new(target, target);
    let Some(paintable) = snapshot.to_paintable(Some(&size)) else {
        let image = gtk4::Image::from_icon_name("image-x-generic-symbolic");
        image.set_pixel_size(FAVICON_SIZE);
        return image.upcast();
    };
    let image = gtk4::Image::from_paintable(Some(&paintable));
    image.set_size_request(FAVICON_SIZE, FAVICON_SIZE);
    image.set_valign(gtk4::Align::Center);
    image.upcast()
}
