//! A titled section with loading / error / content states.

use crate::i18n::tr;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct Section {
    pub root: gtk::Box,
    stack: gtk::Stack,
    pub content: gtk::Box,
    error_label: gtk::Label,
    retry_cb: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl Section {
    pub fn new(title: &str) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        if !title.is_empty() {
            let heading = gtk::Label::new(Some(title));
            heading.add_css_class("title-3");
            heading.set_halign(gtk::Align::Start);
            root.append(&heading);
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
        Self { root, stack, content, error_label, retry_cb }
    }

    pub fn loading(&self) { self.stack.set_visible_child_name("loading"); }
    pub fn show(&self) { self.stack.set_visible_child_name("content"); }

    pub fn error(&self, msg: &str, retry: impl Fn() + 'static) {
        self.error_label.set_text(msg);
        *self.retry_cb.borrow_mut() = Some(Rc::new(retry));
        self.stack.set_visible_child_name("error");
    }
}
