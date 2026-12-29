//! A titled section with loading / error / content states, shared by the
//! dashboard sections and dialog result areas.
//!
//! Sections keep their retry callback in a replaceable slot; the window's
//! destroy handler calls `clear_retry` to break button -> callback -> window
//! reference cycles.

use crate::i18n::tr;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// State container with a title and a stack of loading/error/content pages.
#[derive(Clone)]
pub struct Section {
    pub root: gtk::Box,
    stack: gtk::Stack,
    pub content: gtk::Box,
    error_label: gtk::Label,
    heading: Option<gtk::Label>,
    retry_cb: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl Section {
    pub fn new(title: &str) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let mut heading = None;
        if !title.is_empty() {
            let label = gtk::Label::new(Some(title));
            label.add_css_class("title-3");
            label.set_halign(gtk::Align::Start);
            root.append(&label);
            heading = Some(label);
        }

        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);

        let loading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        loading.set_halign(gtk::Align::Center);
        loading.set_margin_top(16);
        loading.set_margin_bottom(16);
        let spinner = gtk::Spinner::new();
        spinner.set_spinning(true);
        loading.append(&spinner);
        loading.append(&gtk::Label::new(Some(&tr("Loading…"))));
        stack.add_named(&loading, Some("loading"));

        let error = gtk::Box::new(gtk::Orientation::Vertical, 8);
        error.set_halign(gtk::Align::Center);
        error.set_margin_top(16);
        error.set_margin_bottom(16);
        let error_label = gtk::Label::new(None);
        error_label.set_wrap(true);
        error.append(&error_label);
        let retry = gtk::Button::with_label(&tr("Try again"));
        retry.add_css_class("pill");
        error.append(&retry);
        stack.add_named(&error, Some("error"));

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        stack.add_named(&content, Some("content"));

        root.append(&stack);

        let retry_cb: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let cb = retry_cb.clone();
        retry.connect_clicked(move |_| {
            // Clone the callback out before calling it: the callback may show
            // an error again (and replace the slot) synchronously.
            let f = cb.borrow().clone();
            if let Some(f) = f { f(); }
        });

        stack.set_visible_child_name("loading");
        Self { root, stack, content, error_label, heading, retry_cb }
    }

    pub fn set_title(&self, title: &str) {
        if let Some(heading) = &self.heading { heading.set_text(title); }
    }

    pub fn loading(&self) { self.stack.set_visible_child_name("loading"); }
    pub fn show(&self) { self.stack.set_visible_child_name("content"); }

    /// Show the error page and replace any previous retry callback.
    pub fn error(&self, msg: &str, retry: impl Fn() + 'static) {
        self.root.set_visible(true);
        self.error_label.set_text(msg);
        *self.retry_cb.borrow_mut() = Some(Rc::new(retry));
        self.stack.set_visible_child_name("error");
    }

    /// Drop the retry callback so a destroyed window's sections can be freed.
    pub fn clear_retry(&self) {
        *self.retry_cb.borrow_mut() = None;
    }
}
