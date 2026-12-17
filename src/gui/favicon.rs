//! Embedded "Download All Favicons" page.
//!
//! The downloads run on a background thread and report back to the main loop,
//! so the list stays scrollable and the Cancel button reacts immediately while
//! `curl` is still fetching an icon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::glib;
use libadwaita as adw;

use crate::core::db;

struct RowWidgets {
    host: gtk4::Box,
    status: gtk4::Label,
}

/// Builds the page shown by Tools → Download All Favicons.
pub fn build(
    queue: Vec<db::EntryInfo>,
    refresh_entries: Rc<dyn Fn()>,
    refresh_groups: Rc<dyn Fn()>,
    on_close: Rc<dyn Fn()>,
) -> gtk4::Widget {
    let toolbar = adw::ToolbarView::new();

    let header = adw::HeaderBar::new();
    let back = gtk4::Button::from_icon_name("go-previous-symbolic");
    back.set_tooltip_text(Some(&crate::i18n::tr("Back")));
    {
        let on_close = on_close.clone();
        back.connect_clicked(move |_| on_close());
    }
    header.pack_start(&back);
    header.set_title_widget(Some(&adw::WindowTitle::new(
        &crate::i18n::tr("Download All Favicons"),
        "",
    )));

    let cancel = gtk4::Button::with_label(&crate::i18n::tr("Cancel"));
    header.pack_end(&cancel);
    toolbar.add_top_bar(&header);

    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);

    let total = queue.len();
    let summary = gtk4::Label::new(Some(&crate::i18n::tr_fmt(
        "0 of {}",
        &[total.to_string()],
    )));
    summary.set_xalign(0.0);
    summary.add_css_class("heading");
    let progress = gtk4::ProgressBar::new();
    progress.set_fraction(0.0);
    progress.set_show_text(false);
    content.append(&summary);
    content.append(&progress);

    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::None);
    list.add_css_class("boxed-list");

    let mut rows: Vec<RowWidgets> = Vec::with_capacity(total);
    let mut uuids: Vec<String> = Vec::with_capacity(total);
    for entry in &queue {
        let row = gtk4::ListBoxRow::new();
        row.set_activatable(false);

        let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        hbox.set_margin_top(8);
        hbox.set_margin_bottom(8);
        hbox.set_margin_start(10);
        hbox.set_margin_end(10);

        let host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        host.set_size_request(crate::icons::FAVICON_SIZE, crate::icons::FAVICON_SIZE);
        host.set_valign(gtk4::Align::Center);
        host.set_halign(gtk4::Align::Center);
        let placeholder = gtk4::Image::from_icon_name("image-x-generic-symbolic");
        placeholder.set_pixel_size(crate::icons::FAVICON_SIZE);
        placeholder.add_css_class("dim-label");
        host.append(&placeholder);

        let text = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text.set_hexpand(true);
        let url_label = gtk4::Label::new(Some(entry.url.trim()));
        url_label.set_xalign(0.0);
        url_label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        let title_label = gtk4::Label::new(Some(&entry.title));
        title_label.set_xalign(0.0);
        title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_label.add_css_class("dim-label");
        title_label.add_css_class("caption");
        text.append(&url_label);
        text.append(&title_label);

        let status = gtk4::Label::new(Some(&crate::i18n::tr("Waiting")));
        status.set_valign(gtk4::Align::Center);
        status.add_css_class("dim-label");
        status.add_css_class("caption");

        hbox.append(&host);
        hbox.append(&text);
        hbox.append(&status);
        row.set_child(Some(&hbox));
        list.append(&row);
        rows.push(RowWidgets { host, status });
        uuids.push(entry.uuid.clone());
    }

    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&list)
        .build();
    content.append(&scrolled);

    toolbar.set_content(Some(&content));

    // ----------------------------------------------------------------
    // Downloads (background thread → main loop)
    // ----------------------------------------------------------------
    let canceled = Arc::new(AtomicBool::new(false));
    {
        let canceled = canceled.clone();
        let on_close = on_close.clone();
        cancel.connect_clicked(move |_| {
            canceled.store(true, Ordering::Relaxed);
            on_close();
        });
    }

    let (tx, rx) = mpsc::channel::<(usize, Option<Vec<u8>>)>();
    {
        let canceled = canceled.clone();
        std::thread::spawn(move || {
            for (index, entry) in queue.into_iter().enumerate() {
                if canceled.load(Ordering::Relaxed) {
                    break;
                }
                let data = crate::gui::entry_editor::download_favicon(&entry.url);
                if tx.send((index, data)).is_err() {
                    break;
                }
            }
        });
    }

    let rows = Rc::new(rows);
    let uuids = Rc::new(uuids);
    let rx = Rc::new(RefCell::new(rx));
    let done = Rc::new(Cell::new(0usize));
    let found = Rc::new(Cell::new(0usize));
    let finished = Rc::new(Cell::new(false));
    let weak_page = toolbar.downgrade();

    glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
        // The page is removed from the view stack when it is closed, which
        // also has to stop the downloads.
        if weak_page.upgrade().map_or(true, |page| page.parent().is_none()) {
            canceled.store(true, Ordering::Relaxed);
            return glib::ControlFlow::Break;
        }
        if finished.get() {
            return glib::ControlFlow::Break;
        }

        let mut disconnected = false;
        loop {
            match rx.borrow().try_recv() {
                Ok((index, data)) => {
                    let uuid = uuids.get(index).cloned().unwrap_or_default();
                    if let Some(data) = data {
                        if let Some(row) = rows.get(index) {
                            while let Some(child) = row.host.first_child() {
                                row.host.remove(&child);
                            }
                            row.host.append(&crate::icons::favicon_widget(&data));
                            row.status.set_text(&crate::i18n::tr("Found"));
                        }
                        // The update is harmless if the database was locked
                        // or the entry disappeared meanwhile.
                        if !uuid.is_empty() {
                            let _ = db::set_entry_custom_icons(&[(uuid, data)]);
                        }
                        found.set(found.get() + 1);
                    } else if let Some(row) = rows.get(index) {
                        row.status.set_text(&crate::i18n::tr("Not found"));
                    }
                    done.set(done.get() + 1);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        progress.set_fraction(done.get() as f64 / total.max(1) as f64);
        summary.set_text(&crate::i18n::tr_fmt(
            "{} of {} — {} favicon(s) found",
            &[done.get().to_string(), total.to_string(), found.get().to_string()],
        ));

        if disconnected || done.get() >= total {
            finished.set(true);
            refresh_entries();
            refresh_groups();
            progress.set_fraction(1.0);
            cancel.set_label(&crate::i18n::tr("Close"));
            return glib::ControlFlow::Break;
        }

        glib::ControlFlow::Continue
    });

    toolbar.upcast()
}
