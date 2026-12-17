//! Shared chrome for the full-window pages that replace the main view inside
//! the application window, the same way the unlock page does.
//!
//! Database settings, statistics and the application settings use a sidebar
//! with entry-row styled buttons plus a content area; the password generator
//! only has a header and content.
//!
//! The sidebar layout is adaptive: while the window gets narrow the section
//! list becomes a wrapping row of buttons above the content, so the content
//! keeps the full width instead of being squeezed next to the sidebar.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

/// Minimum supported size of a settings page. `AdwBreakpointBin` has no
/// minimum size of its own, so pages must state the smallest size they fit in.
pub const PAGE_MIN_WIDTH: i32 = 360;

/// Builds a sidebar button styled like the entry rows of the main window: a
/// circular colored icon followed by a bold title.
pub fn nav_row(icon: &str, title: &str, _index: usize) -> gtk4::ListBoxRow {
    let row = gtk4::ListBoxRow::new();
    row.set_activatable(true);

    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    content.add_css_class("sidebar-entry");
    content.set_margin_top(4);
    content.set_margin_bottom(4);
    content.set_margin_start(2);
    content.set_margin_end(2);

    let image = gtk4::Image::from_icon_name(icon);
    image.set_pixel_size(16);
    image.set_valign(gtk4::Align::Center);
    content.append(&image);

    let label = gtk4::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    label.set_valign(gtk4::Align::Center);
    label.add_css_class("sidebar-entry-title");
    // The sidebar truncates long section names on narrow layouts; keep the
    // full text reachable as a tooltip.
    label.set_tooltip_text(Some(title));
    content.append(&label);

    row.set_child(Some(&content));
    row
}

/// Sidebar list reusing the navigation styling of the main window groups.
pub fn nav_list() -> gtk4::ListBox {
    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.add_css_class("sidebar-groups");
    list.add_css_class("navigation-sidebar");
    list.set_valign(gtk4::Align::Start);
    list
}

/// Full-page chrome: a header bar with a back button that returns to the main
/// view, and the content area below it.
pub fn shell(
    title: &str,
    content: &impl IsA<gtk4::Widget>,
    on_close: Rc<dyn Fn()>,
) -> adw::ToolbarView {
    shell_with_actions(title, content, on_close, None)
}

/// Same as [`shell`], with extra widgets (buttons, a menu button, …) packed at
/// the trailing edge of the header bar.
pub fn shell_with_actions(
    title: &str,
    content: &impl IsA<gtk4::Widget>,
    on_close: Rc<dyn Fn()>,
    actions: Option<&gtk4::Widget>,
) -> adw::ToolbarView {
    let toolbar = adw::ToolbarView::new();

    let header = adw::HeaderBar::new();
    let back = gtk4::Button::from_icon_name("go-previous-symbolic");
    back.set_tooltip_text(Some(crate::i18n::tr("Back")));
    let on_close_cb = on_close.clone();
    back.connect_clicked(move |_| on_close_cb());
    header.pack_start(&back);

    if let Some(actions) = actions {
        header.pack_end(actions);
    }

    let title_widget = adw::WindowTitle::new(title, "");
    header.set_title_widget(Some(&title_widget));
    toolbar.add_top_bar(&header);

    toolbar.set_content(Some(content));
    toolbar
}

/// Finds the first image and the first label inside a navigation row so the
/// same icon and title can be reused by the narrow layout's buttons.
fn row_icon_and_title(row: &gtk4::ListBoxRow) -> (String, String) {
    let mut icon = String::from("emblem-documents-symbolic");
    let mut title = String::new();
    fn walk(widget: &gtk4::Widget, icon: &mut String, title: &mut String) {
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(image) = current.downcast_ref::<gtk4::Image>() {
                if let Some(name) = image.icon_name() {
                    *icon = name.to_string();
                }
            } else if let Some(label) = current.downcast_ref::<gtk4::Label>() {
                if title.is_empty() {
                    *title = label.label().to_string();
                }
            }
            walk(&current, icon, title);
            child = current.next_sibling();
        }
    }
    if let Some(child) = row.child() {
        walk(&child, &mut icon, &mut title);
    }
    (icon, title)
}

/// Wraps a settings page in a scroll view so its content stays reachable on
/// short windows instead of being clipped. Pages report their own minimum
/// height, which is usually taller than the minimum window height.
pub fn scrollable(page: &impl IsA<gtk4::Widget>) -> gtk4::ScrolledWindow {
    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .overlay_scrolling(false)
        .child(page)
        .build()
}

/// Wraps a table so its columns keep their readable width and the view scrolls
/// horizontally instead of squeezing the cells. A horizontal `Automatic` policy
/// is also what stops the table's minimum width from propagating to the window.
pub fn hscrollable(widget: &impl IsA<gtk4::Widget>) -> gtk4::ScrolledWindow {
    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .overlay_scrolling(false)
        .child(widget)
        .build()
}

/// Sidebar + content layout used by the settings pages, built from the
/// libadwaita navigation widgets: an `AdwNavigationSplitView` with one
/// `AdwNavigationPage` per side, each with its own header bar.
///
/// Wide windows show both pages side by side. Once the view is narrower than
/// 560sp the split view collapses to a single page: the sidebar first, and the
/// content after a section is chosen, with the automatic back button of the
/// content header returning to the sidebar.
///
/// `bottom` is an optional action bar pinned to the bottom of the content
/// page, and `header_actions` is an optional action area packed into the
/// content header bar. Pages that edit data use the header actions so the
/// Apply/Cancel/OK buttons sit next to the window controls and can be hidden
/// while there is nothing to save.
pub fn split(
    title: &str,
    sidebar: &gtk4::ListBox,
    content: &gtk4::Stack,
    on_close: Rc<dyn Fn()>,
    bottom: Option<&gtk4::Widget>,
    header_actions: Option<&gtk4::Widget>,
) -> gtk4::Widget {
    // The first section title doubles as the initial content page title.
    let first_title = sidebar
        .row_at_index(0)
        .map(|row| row_icon_and_title(&row).1)
        .unwrap_or_default();

    // ----------------------------------------------------------------
    // Sidebar page
    // ----------------------------------------------------------------
    let sidebar_header = adw::HeaderBar::new();
    let back = gtk4::Button::from_icon_name("go-previous-symbolic");
    back.set_tooltip_text(Some(crate::i18n::tr("Back")));
    back.connect_clicked(move |_| on_close());
    sidebar_header.pack_start(&back);
    sidebar_header.set_title_widget(Some(&adw::WindowTitle::new(title, "")));

    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&scrollable(sidebar)));

    let sidebar_page = adw::NavigationPage::builder()
        .title(title)
        .child(&sidebar_toolbar)
        .build();

    // ----------------------------------------------------------------
    // Content page
    // ----------------------------------------------------------------
    let window_title = adw::WindowTitle::new(&first_title, "");
    let content_header = adw::HeaderBar::new();
    content_header.set_title_widget(Some(&window_title));
    if let Some(actions) = header_actions {
        content_header.pack_end(actions);
    }

    content.set_hexpand(true);
    content.set_vexpand(true);

    let content_toolbar = adw::ToolbarView::new();
    content_toolbar.add_top_bar(&content_header);
    content_toolbar.set_content(Some(content));
    if let Some(bottom) = bottom {
        content_toolbar.add_bottom_bar(bottom);
    }

    let content_page = adw::NavigationPage::builder()
        .title(&first_title)
        .child(&content_toolbar)
        .build();

    let split_view = adw::NavigationSplitView::new();
    split_view.set_sidebar(Some(&sidebar_page));
    split_view.set_content(Some(&content_page));

    // Keep the content header title in sync with the selected section. The
    // programmatic initial selection (done by the callers right after this
    // returns) must not push the content page on narrow windows, so the
    // collapse behavior only reacts after the first main-loop iteration.
    let ready = Rc::new(Cell::new(false));
    {
        let ready = ready.clone();
        gtk4::glib::idle_add_local_once(move || ready.set(true));
    }
    let show_section: Rc<dyn Fn(&gtk4::ListBoxRow)> = {
        let window_title = window_title.clone();
        let content_page = content_page.clone();
        let split_view = split_view.clone();
        let ready = ready.clone();
        Rc::new(move |row: &gtk4::ListBoxRow| {
            let (_, title) = row_icon_and_title(row);
            if title.is_empty() {
                return;
            }
            window_title.set_title(&title);
            content_page.set_title(&title);
            if ready.get() {
                split_view.set_show_content(true);
            }
        })
    };
    {
        let show_section = show_section.clone();
        sidebar.connect_row_selected(move |_, row| {
            if let Some(row) = row {
                show_section(row);
            }
        });
    }
    {
        // Selecting the row that is already current does not emit
        // row-selected, but after returning to the sidebar the content must
        // still be reachable again.
        let show_section = show_section.clone();
        sidebar.connect_row_activated(move |_, row| show_section(row));
    }

    let bin = adw::BreakpointBin::new();
    bin.set_width_request(PAGE_MIN_WIDTH);
    bin.set_height_request(320);
    bin.set_child(Some(&split_view));

    let breakpoint = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 560sp")
            .expect("valid breakpoint condition"),
    );
    breakpoint.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    breakpoint.add_setter(&split_view, "show-content", Some(&false.to_value()));
    bin.add_breakpoint(breakpoint);

    bin.upcast()
}
