use super::{layout::*, Answer, Card, Completion};
use gtk::{gdk, glib, pango, prelude::*};
use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    rc::{Rc, Weak},
};
use tauri::{webview::PlatformWebview, Window};
use zeroize::Zeroizing;

thread_local! {
    static ACTIVE: RefCell<Option<Rc<Dialog>>> = const { RefCell::new(None) };
}

struct ControlWidget {
    widget: gtk::Widget,
    clip: Option<gtk::Layout>,
    label: Option<gtk::Label>,
    caption: Option<gtk::Label>,
    icon: Option<Rc<Cell<(Icon, u32)>>>,
    css: gtk::CssProvider,
    control: Option<Control>,
    bounds: Cell<Rect>,
}

struct OfferView {
    scroll: gtk::ScrolledWindow,
    canvas: gtk::Layout,
    sides: [gtk::Label; 2],
}

struct Dialog {
    id: usize,
    card: Card,
    window: gtk::ApplicationWindow,
    host: gtk::Overlay,
    background: gtk::Box,
    exchange: gtk::Widget,
    stage: gtk::Overlay,
    viewport_bounds: Cell<Rect>,
    picker_bounds: Cell<Option<Rect>>,
    viewport: gtk::ScrolledWindow,
    offer: Option<OfferView>,
    canvas: gtk::Layout,
    body: gtk::EventBox,
    picker_body: gtk::EventBox,
    pointer: gtk::DrawingArea,
    geometry: Cell<(i32, i32)>,
    controls: RefCell<Vec<ControlWidget>>,
    choice: Cell<usize>,
    picker: Cell<bool>,
    feedback_timer: RefCell<Option<glib::SourceId>>,
    previous_focus: Option<gtk::Widget>,
    previous_sensitivity: bool,
    previous_visibility: Vec<(gtk::Widget, bool)>,
    handlers: RefCell<Vec<glib::SignalHandlerId>>,
    completion: RefCell<Option<Completion>>,
}

fn load_style(css: &gtk::CssProvider, rule: &str) -> Result<(), String> {
    css.load_from_data(rule.as_bytes())
        .map_err(|error| format!("Could not style native wallet card: {error}"))
}

fn style(widget: &impl IsA<gtk::Widget>, rule: &str) -> Result<(), String> {
    let css = gtk::CssProvider::new();
    load_style(&css, rule)?;
    widget
        .style_context()
        .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    Ok(())
}

pub fn show(id: usize, window: &Window, view: PlatformWebview, card: Card, completion: Completion) {
    match Dialog::new(id, window, view, card) {
        Ok(Some(dialog)) => {
            *dialog.completion.borrow_mut() = Some(completion);
            ACTIVE.with(|active| *active.borrow_mut() = Some(dialog.clone()));
            dialog.begin();
        }
        Ok(None) => {
            let _ = completion.send(Ok(Answer::Cancelled));
        }
        Err(error) => {
            let _ = completion.send(Err(error));
        }
    }
}

pub fn cancel(id: usize) {
    let dialog = ACTIVE.with(|active| active.borrow().clone());
    if let Some(dialog) = dialog.filter(|dialog| dialog.id == id) {
        dialog.finish(Ok(Answer::Cancelled));
    }
}

pub fn update(id: usize, listing: crate::native_ui::Listing) {
    let dialog = ACTIVE.with(|active| active.borrow().clone());
    if let Some(dialog) = dialog.filter(|dialog| dialog.id == id) {
        dialog.card.set_listing(listing);
        if let Err(error) = dialog.layout() {
            dialog.finish(Err(error));
        }
    }
}

impl Dialog {
    fn new(
        id: usize,
        window: &Window,
        exchange: PlatformWebview,
        card: Card,
    ) -> Result<Option<Rc<Self>>, String> {
        let background = window.default_vbox().map_err(|error| error.to_string())?;
        let window = window.gtk_window().map_err(|error| error.to_string())?;
        if !window.is_mapped()
            || window
                .window()
                .is_some_and(|window| window.state().contains(gdk::WindowState::ICONIFIED))
        {
            return Ok(None);
        }
        if ACTIVE.with(|active| active.borrow().is_some()) {
            return Err("Another native card is open".into());
        }
        let exchange: gtk::Widget = exchange.inner().upcast();
        let children = background.children();
        if !children.contains(&exchange) {
            return Err("Exchange view is outside the wallet window".into());
        }
        let previous_visibility: Vec<(gtk::Widget, bool)> = children
            .into_iter()
            .map(|child| {
                let visible = child.is_visible();
                (child, visible)
            })
            .collect();
        let initial_size = background.allocation();
        let previous_focus = window.focused_widget();
        let previous_sensitivity = background.property::<bool>("sensitive");
        // Tauri keeps this box for later add_child calls.
        let host = if let Some(host) = background
            .parent()
            .and_then(|widget| widget.downcast::<gtk::Overlay>().ok())
        {
            host
        } else {
            let host = gtk::Overlay::new();
            window.remove(&background);
            host.add(&background);
            window.add(&host);
            host.show();
            host
        };
        let stage = gtk::Overlay::new();
        let scrim = gtk::EventBox::new();
        let (rgb, alpha) = card.scrim();
        let [r, g, b, _] = rgb.rotate_left(8).to_be_bytes();
        style(
            &scrim,
            &format!(
                "* {{ background-color: rgba({r},{g},{b},{}); }}",
                f64::from(alpha) / 255.0
            ),
        )?;
        stage.add(&scrim);

        let viewport = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        viewport.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        viewport.set_overlay_scrolling(true);
        viewport.set_can_focus(false);
        style(
            &viewport,
            "scrolledwindow, viewport { background: transparent; }",
        )?;
        stage.add_overlay(&viewport);
        let canvas = gtk::Layout::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        style(&canvas, "* { background: transparent; }")?;
        viewport.add(&canvas);

        let body = gtk::EventBox::new();
        let color = card.background();
        let border = if matches!(card, Card::Password { .. }) {
            0x2b3742
        } else {
            0x2c3237
        };
        style(&body, &format!("* {{ background: #{color:06x}; border: 1px solid #{border:06x}; border-radius: 16px; }}"))?;
        canvas.put(&body, 0, 0);
        let picker_body = gtk::EventBox::new();
        style(
            &picker_body,
            &format!("* {{ background: #{PICKER_BG:06x}; border: 1px solid #52616e; border-radius: 8px; }}"),
        )?;
        canvas.put(&picker_body, 0, 0);
        picker_body.set_no_show_all(true);
        let pointer = gtk::DrawingArea::new();
        pointer.set_no_show_all(true);
        pointer.connect_draw(|_, cr| {
            cr.move_to(0.0, 12.5);
            cr.line_to(13.0, 0.5);
            cr.line_to(26.0, 12.5);
            cr.close_path();
            cr.set_source_rgb(0.075, 0.106, 0.133);
            let _ = cr.fill();
            cr.move_to(0.5, 12.5);
            cr.line_to(13.0, 0.5);
            cr.line_to(25.5, 12.5);
            cr.set_source_rgb(0.322, 0.380, 0.431);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            glib::Propagation::Stop
        });
        canvas.put(&pointer, 0, 0);
        let offer = if matches!(&card, Card::Review(review) if review.offer.is_some()) {
            let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
            scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            scroll.set_can_focus(false);
            style(
                &scroll,
                "scrolledwindow, viewport { background: transparent; }",
            )?;
            canvas.put(&scroll, 0, 0);
            let canvas = gtk::Layout::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
            style(&canvas, "* { background: transparent; }")?;
            scroll.add(&canvas);
            let sides = [gtk::Label::new(None), gtk::Label::new(None)];
            for side in &sides {
                style(
                    side,
                    "* { background: #181d21; border: 1px solid #353b41; border-radius: 10px; }",
                )?;
                canvas.put(side, 0, 0);
            }
            Some(OfferView {
                scroll,
                canvas,
                sides,
            })
        } else {
            None
        };
        let choice = match &card {
            Card::Password { choice, .. } => *choice,
            Card::Review(_) => 0,
        };
        let dialog = Rc::new(Self {
            id,
            card,
            window,
            host,
            background,
            exchange,
            stage,
            viewport_bounds: Cell::new(Rect::default()),
            picker_bounds: Cell::new(None),
            viewport,
            offer,
            canvas,
            body,
            picker_body,
            pointer,
            geometry: Cell::new((initial_size.width(), initial_size.height())),
            controls: RefCell::new(Vec::new()),
            choice: Cell::new(choice),
            picker: Cell::new(false),
            feedback_timer: RefCell::new(None),
            previous_focus,
            previous_sensitivity,
            previous_visibility,
            handlers: RefCell::new(Vec::new()),
            completion: RefCell::new(None),
        });
        for area in [&scrim, &dialog.body] {
            area.add_events(gdk::EventMask::BUTTON_PRESS_MASK);
            let weak = Rc::downgrade(&dialog);
            area.connect_button_press_event(move |_, _| {
                if let Some(dialog) = weak.upgrade() {
                    dialog.set_picker(false, false);
                }
                glib::Propagation::Stop
            });
        }
        // The transparent strip beside the picker belongs to the scrolling canvas.
        dialog
            .picker_body
            .add_events(gdk::EventMask::BUTTON_PRESS_MASK);
        dialog.canvas.add_events(gdk::EventMask::BUTTON_PRESS_MASK);
        let weak = Rc::downgrade(&dialog);
        dialog
            .canvas
            .connect_button_press_event(move |canvas, event| {
                if event.window() != canvas.bin_window() {
                    return glib::Propagation::Proceed;
                }
                if let Some(dialog) = weak.upgrade() {
                    dialog.set_picker(false, false);
                }
                glib::Propagation::Stop
            });
        Ok(Some(dialog))
    }

    fn begin(self: &Rc<Self>) {
        for (child, _) in &self.previous_visibility {
            child.set_visible(*child == self.exchange);
        }
        self.background.set_sensitive(false);
        let mut handlers = self.handlers.borrow_mut();
        let weak = Rc::downgrade(self);
        handlers.push(self.window.connect_key_press_event(move |_, event| {
            weak.upgrade()
                .map_or(glib::Propagation::Proceed, |dialog| dialog.key(event))
        }));
        let weak = Rc::downgrade(self);
        handlers.push(self.window.connect_set_focus(move |_, widget| {
            if let Some(dialog) = weak.upgrade() {
                if widget.is_none_or(|widget| !widget.is_ancestor(&dialog.stage)) {
                    let weak = Rc::downgrade(&dialog);
                    glib::idle_add_local_once(move || {
                        if let Some(dialog) = weak.upgrade() {
                            dialog.contain_focus();
                        }
                    });
                }
            }
        }));
        let weak = Rc::downgrade(self);
        handlers.push(self.window.connect_focus_in_event(move |_, _| {
            if let Some(dialog) = weak.upgrade() {
                dialog.contain_focus();
            }
            glib::Propagation::Proceed
        }));
        let id = self.id;
        handlers.push(self.window.connect_unmap(move |_| cancel(id)));
        handlers.push(self.window.connect_delete_event(move |_, _| {
            cancel(id);
            glib::Propagation::Proceed
        }));
        handlers.push(self.window.connect_window_state_event(move |_, event| {
            if event
                .new_window_state()
                .contains(gdk::WindowState::ICONIFIED)
            {
                cancel(id);
            }
            glib::Propagation::Proceed
        }));
        drop(handlers);

        self.host.add_overlay(&self.stage);
        if let Err(error) = self.layout() {
            self.finish(Err(error));
            return;
        }
        // Allocate the scroll view from the host size independently of its content.
        // GTK's Rust bindings omit this signal because it has an output rectangle.
        unsafe {
            glib::signal::connect_raw(
                self.stage.as_ptr().cast(),
                c"get-child-position".as_ptr(),
                Some(std::mem::transmute::<*const (), unsafe extern "C" fn()>(
                    place_viewport as *const (),
                )),
                Box::into_raw(Box::new(Rc::downgrade(self))),
            );
        }
        let weak = Rc::downgrade(self);
        self.stage.connect_size_allocate(move |_, _| {
            if let Some(dialog) = weak.upgrade() {
                let host = dialog.host.allocation();
                let geometry = (host.width(), host.height());
                if dialog.geometry.replace(geometry) != geometry {
                    let weak = Rc::downgrade(&dialog);
                    glib::idle_add_local_once(move || {
                        if let Some(dialog) = weak
                            .upgrade()
                            .filter(|dialog| dialog.completion.borrow().is_some())
                        {
                            if let Err(error) = dialog.layout() {
                                dialog.finish(Err(error));
                            }
                        }
                    });
                }
            }
        });
        self.stage.show_all();
        self.focus(self.card.initial_focus());
    }

    fn layout(self: &Rc<Self>) -> Result<(), String> {
        let (width, height) = self.geometry.get();
        let layout = arrange(
            &self.card,
            width,
            height,
            self.choice.get(),
            self.picker.get(),
            self.feedback_timer.borrow().is_some(),
            |text, font, width| {
                let layout = self.stage.create_pango_layout(Some(text));
                let mut desc = pango::FontDescription::new();
                desc.set_family(if font.mono {
                    "monospace"
                } else {
                    "Liberation Sans,sans-serif"
                });
                desc.set_absolute_size(f64::from(font.size * pango::SCALE));
                desc.set_weight(if font.bold {
                    pango::Weight::Semibold
                } else {
                    pango::Weight::Normal
                });
                layout.set_font_description(Some(&desc));
                layout.set_wrap(pango::WrapMode::WordChar);
                layout.set_attributes(Some(&literal_wrap()));
                if width > 0 {
                    layout.set_width(width * pango::SCALE);
                }
                let (width, height) = layout.pixel_size();
                (width, height.max(1))
            },
        );
        if self.viewport_bounds.replace(layout.viewport) != layout.viewport {
            self.stage.queue_allocate();
        }
        let mut shrink = 0;
        if let (Some(view), Some(list)) = (&self.offer, layout.offer) {
            shrink = list.height() - list.visible;
            self.canvas.move_(&view.scroll, 0, list.top());
            view.scroll.set_size_request(layout.card.w, list.visible);
            view.canvas
                .set_size(layout.card.w as u32, list.height() as u32);
            for (side, rect) in view.sides.iter().zip(list.sides) {
                view.canvas.move_(side, rect.x, rect.y - list.top());
                side.set_size_request(rect.w, rect.h);
            }
        }
        self.canvas.set_size(
            layout.card.w as u32,
            (layout.content_height - shrink) as u32,
        );
        self.body
            .set_size_request(layout.card.w, layout.card.h - shrink);
        self.picker_bounds.set(layout.picker);
        if let Some(picker) = layout.picker {
            self.canvas
                .move_(&self.picker_body, picker.x, picker.y + 12);
            self.picker_body.set_size_request(picker.w, picker.h - 12);
            self.canvas.move_(
                &self.pointer,
                picker.x + layout.picker_anchor - 13,
                picker.y,
            );
            self.pointer.set_size_request(27, 13);
            self.picker_body.show();
            self.pointer.show();
        } else {
            self.picker_body.hide();
            self.pointer.hide();
        }

        let mut controls = self.controls.borrow_mut();
        for (index, item) in layout.items.iter().enumerate() {
            let mut rect = item.rect;
            let mut canvas = &self.canvas;
            if let (Some(view), Some(list)) = (&self.offer, layout.offer) {
                if list.contains(rect) {
                    rect.y -= list.top();
                    canvas = &view.canvas;
                } else if rect.y >= list.sides[1].bottom() {
                    rect.y -= shrink;
                }
            }
            if controls.len() == index {
                let slot = self.create_control(item);
                if let Some(clip) = &slot.clip {
                    canvas.put(clip, 0, 0);
                } else {
                    canvas.put(&slot.widget, 0, 0);
                }
                controls.push(slot);
            }
            let slot = &controls[index];
            if item.control == Some(Control::Confirm) {
                slot.widget.set_sensitive(self.card.ready());
            } else if matches!(item.control, Some(Control::CopyAddress(_))) {
                if let (Some(accessible), Some(hint)) = (slot.widget.accessible(), &item.hint) {
                    use gtk::atk::prelude::*;
                    accessible.set_name(hint);
                }
            }
            slot.bounds.set(rect);
            if let (Some(clip), Some(opacity)) = (&slot.clip, item.reveal) {
                let visible = item.visible_height();
                canvas.move_(clip, rect.x, rect.y);
                clip.set_size_request(rect.w, visible);
                clip.set_visible(visible > 0);
                clip.set_opacity(opacity);
                slot.widget
                    .set_sensitive(self.card.copy_control() == item.control);
            } else {
                canvas.move_(&slot.widget, rect.x, rect.y);
            }
            slot.widget.set_size_request(item.rect.w, item.rect.h);
            if let Some(label) = &slot.label {
                label.set_text(&item.title);
                if matches!(item.control, Some(Control::CopyAddress(_))) && item.reveal.is_none() {
                    // Keep the first and last five letters the same cyan as the short address.
                    let attrs = literal_wrap();
                    let mut middle = pango::AttrColor::new_foreground(0xf8f8, 0xf9f9, 0xfafa);
                    middle.set_start_index(5);
                    middle.set_end_index(item.title.len() as u32 - 5);
                    attrs.insert(middle);
                    label.set_attributes(Some(&attrs));
                }
            }
            if let (Some(caption), Some(text)) = (&slot.caption, &item.caption) {
                caption.set_text(text);
            }
            let color = item.color;
            if let (Some(paint), Some(icon)) = (&slot.icon, item.icon) {
                paint.set((icon, item.icon_color()));
                slot.widget.queue_draw();
            }
            let size = item.font.size;
            let weight = if item.font.bold { 600 } else { 400 };
            let fill = item
                .fill
                .map_or_else(|| "transparent".into(), |rgb| format!("#{rgb:06x}"));
            let border = item
                .border
                .map_or_else(|| "none".into(), |rgb| format!("1px solid #{rgb:06x}"));
            let radius = item.radius;
            let caption = if self.card.ready() {
                CAPTION
            } else {
                disabled(CAPTION)
            };
            let padding = if item.control == Some(Control::Password) {
                "0 14px"
            } else if matches!(item.icon, Some(Icon::Arrow)) {
                "0 18px"
            } else if matches!(item.control, Some(Control::CopyAddress(_))) {
                "0 12px"
            } else if item.control == Some(Control::Issuer) {
                "0 6px"
            } else {
                "0"
            };
            let family = if item.font.mono {
                "monospace"
            } else {
                "\"Liberation Sans\", sans-serif"
            };
            let rule = format!("* {{ font-family: {family}; font-size: {size}px; font-weight: {weight};
                color: #{color:06x}; min-width: 0; min-height: 0; padding: 0; margin: 0; box-shadow: none;
                text-shadow: none; background-image: none; outline-offset: -3px; }}
                button, entry, .native-term {{ background-color: {fill}; border: {border}; border-radius: {radius}px; padding: {padding}; }}
                button:focus, entry:focus {{ outline: none; box-shadow: inset 0 0 0 1px #36bed5; }}
                .native-caption {{ font-size: 11px; font-weight: 400; color: #{caption:06x}; }}");
            load_style(&slot.css, &rule)?;
            slot.widget.show_all();
        }
        for slot in controls.iter().skip(layout.items.len()) {
            if let Some(clip) = &slot.clip {
                clip.hide();
            }
            slot.widget.hide();
        }
        Ok(())
    }

    fn create_control(self: &Rc<Self>, item: &Item) -> ControlWidget {
        let mut label = None;
        let mut caption = None;
        let mut paint = None;
        let widget: gtk::Widget = match item.control {
            Some(Control::Password) => {
                let entry = gtk::Entry::new();
                entry.set_visibility(false);
                entry.set_placeholder_text(Some("Enter password"));
                entry.set_input_purpose(gtk::InputPurpose::Password);
                entry.set_input_hints(gtk::InputHints::NO_SPELLCHECK);
                entry.set_width_chars(1);
                entry.upcast()
            }
            Some(control) => {
                let button = gtk::Button::new();
                let text = make_label(item.align);
                let trailing_icon = matches!(control, Control::CopyAddress(_))
                    || matches!(
                        item.icon,
                        Some(Icon::Arrow | Icon::ExternalLink | Icon::Chevron(_))
                    );
                let horizontal = control == Control::Clock || trailing_icon;
                let orientation = if horizontal {
                    gtk::Orientation::Horizontal
                } else {
                    gtk::Orientation::Vertical
                };
                let body = gtk::Box::new(orientation, if horizontal { 4 } else { 2 });
                body.set_valign(gtk::Align::Center);
                if control == Control::Clock {
                    text.set_line_wrap(false);
                    text.set_max_width_chars(-1);
                    body.set_halign(gtk::Align::Center);
                    let attributes = pango::AttrList::new();
                    attributes.insert(pango::AttrInt::new_underline(pango::Underline::Single));
                    text.set_attributes(Some(&attributes));
                }
                if let Some(icon) = item.icon {
                    let (area, state) = icon_widget(icon, item.color);
                    paint = Some(state);
                    if matches!(icon, Icon::Close) {
                        body.add(&area);
                    } else if trailing_icon {
                        body.pack_start(&text, true, true, 0);
                        body.pack_end(&area, false, false, 0);
                    } else {
                        body.add(&area);
                        body.add(&text);
                    }
                } else {
                    body.add(&text);
                }
                if item.caption.is_some() {
                    let note = make_label(Align::Center);
                    note.style_context().add_class("native-caption");
                    body.add(&note);
                    caption = Some(note);
                }
                button.add(&body);
                if let Some(accessible) = button.accessible() {
                    use gtk::atk::prelude::*;
                    match control {
                        Control::Close => accessible.set_name("Close"),
                        Control::Clock => accessible.set_name("Signing lock"),
                        Control::Timeout(index) => accessible.set_name(TIMEOUTS[index]),
                        _ => accessible.set_name(item.hint.as_deref().unwrap_or(&item.title)),
                    }
                }
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(dialog) = weak.upgrade() {
                        dialog.activate(control);
                    }
                });
                label = Some(text);
                button.upcast()
            }
            None if item.title.is_empty() => gtk::EventBox::new().upcast(),
            None => {
                let text = make_label(item.align);
                label = Some(text.clone());
                text.upcast()
            }
        };
        if item.control.is_none() {
            widget.style_context().add_class("native-term");
        }
        if matches!(
            item.control,
            Some(Control::Password | Control::Cancel | Control::Confirm)
        ) {
            let weak = Rc::downgrade(self);
            // Closing a scrolled picker can move the button before a click completes.
            widget.connect_button_release_event(move |_, _| {
                if let Some(dialog) = weak.upgrade().filter(|dialog| dialog.picker.get()) {
                    let weak = Rc::downgrade(&dialog);
                    glib::idle_add_local_once(move || {
                        if let Some(dialog) = weak.upgrade() {
                            dialog.set_picker(false, false);
                        }
                    });
                }
                glib::Propagation::Proceed
            });
        }
        let css = gtk::CssProvider::new();
        widget
            .style_context()
            .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        if let Some(label) = &label {
            label
                .style_context()
                .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        if let Some(caption) = &caption {
            caption
                .style_context()
                .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        // Clip the box without rewrapping its contents as the row opens.
        let clip = if item.reveal.is_some() {
            let clip = gtk::Layout::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
            clip.set_no_show_all(true);
            clip.put(&widget, 0, 0);
            Some(clip)
        } else {
            None
        };
        ControlWidget {
            widget,
            clip,
            label,
            caption,
            icon: paint,
            css,
            control: item.control,
            bounds: Cell::new(item.rect),
        }
    }

    fn control(&self, control: Control) -> Option<gtk::Widget> {
        self.controls
            .borrow()
            .iter()
            .find(|slot| slot.control == Some(control))
            .map(|slot| slot.widget.clone())
    }

    fn focused(&self) -> Option<Control> {
        let widget = self.window.focused_widget()?;
        self.controls
            .borrow()
            .iter()
            .find(|slot| slot.widget == widget)?
            .control
    }

    fn focus(&self, control: Control) {
        let target = self
            .controls
            .borrow()
            .iter()
            .find(|slot| slot.control == Some(control))
            .map(|slot| (slot.widget.clone(), slot.bounds.get()));
        if let Some((widget, rect)) = target {
            widget.grab_focus();
            if let Some(view) = &self.offer {
                if matches!(control, Control::ToggleAddress(_) | Control::CopyAddress(_)) {
                    view.scroll
                        .vadjustment()
                        .clamp_page(f64::from(rect.y), f64::from(rect.bottom()));
                    let area = view.scroll.allocation();
                    let top = area.y() + rect.y - view.scroll.vadjustment().value() as i32;
                    self.scroll_to(Rect::new(0, top, rect.w, rect.h));
                    return;
                }
            }
            self.scroll_to(rect);
        }
    }

    fn scroll_to(&self, rect: Rect) {
        let adj = self.viewport.vadjustment();
        adj.clamp_page(f64::from(rect.y), f64::from(rect.bottom()));
    }

    fn contain_focus(&self) {
        if self.completion.borrow().is_some() && self.focused().is_none() {
            self.focus(self.card.initial_focus());
        }
    }

    fn set_picker(self: &Rc<Self>, open: bool, focus: bool) {
        if self.completion.borrow().is_none() || self.picker.replace(open) == open {
            return;
        }
        let option_focused = matches!(self.focused(), Some(Control::Timeout(_)));
        if let Err(error) = self.layout() {
            self.finish(Err(error));
            return;
        }
        if focus || option_focused {
            self.focus(Control::Clock);
        }
        if open {
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(dialog) = weak.upgrade().filter(|dialog| dialog.picker.get()) {
                    if let Some(rect) = dialog.picker_bounds.get() {
                        dialog.scroll_to(rect);
                    }
                }
            });
        }
    }

    fn key(self: &Rc<Self>, key: &gdk::EventKey) -> glib::Propagation {
        use gdk::keys::constants as keys;
        let focused = self.focused();
        match key.keyval() {
            keys::Escape => {
                if self.picker.get() {
                    self.set_picker(false, true);
                } else {
                    self.finish(Ok(Answer::Cancelled));
                }
            }
            keys::Tab | keys::ISO_Left_Tab | keys::KP_Tab => {
                self.focus(shift_focus(
                    &self.card,
                    focused,
                    key.state().contains(gdk::ModifierType::SHIFT_MASK),
                    self.picker.get(),
                ));
            }
            keys::Return | keys::KP_Enter => match focused {
                Some(Control::Password) => self.activate(Control::Confirm),
                Some(
                    control @ (Control::Issuer
                    | Control::ToggleAddress(_)
                    | Control::CopyAddress(_)
                    | Control::Clock
                    | Control::Timeout(_)),
                ) => self.activate(control),
                _ => {}
            },
            keys::space if matches!(focused, Some(Control::Clock | Control::Timeout(_))) => {
                self.activate(focused.unwrap());
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn stop_copy_feedback(&self) {
        if let Some(timer) = self.feedback_timer.take() {
            timer.remove();
        }
    }

    fn show_copy_feedback(self: &Rc<Self>) {
        self.stop_copy_feedback();
        let weak = Rc::downgrade(self);
        let delay = std::time::Duration::from_millis(COPY_FEEDBACK_MS.into());
        let timer = glib::timeout_add_local_once(delay, move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.feedback_timer.take();
                if let Err(error) = dialog.layout() {
                    dialog.finish(Err(error));
                }
            }
        });
        self.feedback_timer.replace(Some(timer));
        if let Err(error) = self.layout() {
            self.finish(Err(error));
        }
    }

    fn activate(self: &Rc<Self>, control: Control) {
        match control {
            Control::Issuer => self.card.open_issuer(),
            Control::ToggleAddress(index) => {
                let Card::Review(review) = &self.card else {
                    return;
                };
                let running = self.card.animating_address();
                let animate = self
                    .stage
                    .settings()
                    .is_some_and(|settings| settings.is_gtk_enable_animations());
                self.stop_copy_feedback();
                review.toggle_address(index, animate);
                if !running && self.card.animating_address() {
                    let weak = Rc::downgrade(self);
                    self.stage.add_tick_callback(move |_, _| {
                        let Some(dialog) = weak.upgrade() else {
                            return glib::ControlFlow::Break;
                        };
                        if let Err(error) = dialog.layout() {
                            dialog.finish(Err(error));
                            return glib::ControlFlow::Break;
                        }
                        if dialog.card.animating_address() {
                            glib::ControlFlow::Continue
                        } else {
                            glib::ControlFlow::Break
                        }
                    });
                }
                if let Err(error) = self.layout() {
                    self.finish(Err(error));
                } else if let Some(view) = &self.offer {
                    if self.card.copy_control().is_some() {
                        let adj = view.scroll.vadjustment();
                        let rect = self.controls.borrow().last().unwrap().bounds.get();
                        glib::idle_add_local_once(move || {
                            adj.clamp_page(f64::from(rect.y - 26), f64::from(rect.bottom()));
                        });
                    }
                }
            }
            Control::CopyAddress(_) => {
                if let Some(address) = self.card.expanded_address(control) {
                    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(address);
                    self.show_copy_feedback();
                }
            }
            Control::Cancel | Control::Close => self.finish(Ok(Answer::Cancelled)),
            Control::Clock => self.set_picker(!self.picker.get(), true),
            Control::Timeout(choice) => {
                self.choice.set(choice);
                self.set_picker(false, true);
            }
            Control::Confirm => {
                if let Some(entry) = self.control(Control::Password).and_downcast::<gtk::Entry>() {
                    // GTK lends the text. The copy that leaves GTK has a wiping owner.
                    use glib::translate::ToGlibPtr;
                    let value = unsafe {
                        CStr::from_ptr(gtk::ffi::gtk_entry_get_text(entry.to_glib_none().0))
                    };
                    let result = value
                        .to_str()
                        .map(|text| {
                            Answer::Password(Zeroizing::new(text.to_owned()), self.choice.get())
                        })
                        .map_err(|_| "Native password entry returned invalid text".into());
                    self.finish(result);
                } else {
                    self.finish(Ok(Answer::Approved));
                }
            }
            Control::Password => {}
        }
    }

    fn finish(&self, result: Result<Answer, String>) {
        let Some(completion) = self.completion.borrow_mut().take() else {
            return;
        };
        ACTIVE.with(|active| active.borrow_mut().take());
        self.stop_copy_feedback();
        for handler in self.handlers.borrow_mut().drain(..) {
            self.window.disconnect(handler);
        }
        if let Some(entry) = self.control(Control::Password).and_downcast::<gtk::Entry>() {
            entry.set_text("");
        }
        self.host.remove(&self.stage);
        self.background.set_sensitive(self.previous_sensitivity);
        for (widget, visible) in &self.previous_visibility {
            widget.set_visible(*visible);
        }
        if self.window.is_active() {
            if let Some(widget) = self.previous_focus.as_ref().filter(|widget| {
                widget.is_mapped() && widget.is_sensitive() && widget.is_ancestor(&self.window)
            }) {
                widget.grab_focus();
            }
        }
        let _ = completion.send(result);
    }
}

unsafe extern "C" fn place_viewport(
    _: *mut gtk::ffi::GtkOverlay,
    _: *mut gtk::ffi::GtkWidget,
    bounds: *mut gdk::ffi::GdkRectangle,
    dialog: *const Weak<Dialog>,
) -> glib::ffi::gboolean {
    let Some(dialog) = (*dialog).upgrade() else {
        return 0;
    };
    let rect = dialog.viewport_bounds.get();
    *bounds = gdk::ffi::GdkRectangle {
        x: rect.x,
        y: rect.y,
        width: rect.w,
        height: rect.h,
    };
    1
}

fn icon_widget(icon: Icon, rgb: u32) -> (gtk::DrawingArea, Rc<Cell<(Icon, u32)>>) {
    let area = gtk::DrawingArea::new();
    if matches!(icon, Icon::ExternalLink) {
        area.set_size_request(11, 11);
        area.set_valign(gtk::Align::Center);
    } else {
        area.set_size_request(22, 22);
    }
    area.set_halign(gtk::Align::Center);
    let state = Rc::new(Cell::new((icon, rgb)));
    let paint = state.clone();
    area.connect_draw(move |_, cr| {
        let (icon, rgb) = paint.get();
        let [r, g, b, _] = rgb.rotate_left(8).to_be_bytes();
        cr.set_source_rgb(
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
        );
        cr.set_line_width(1.8);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        match icon {
            Icon::Close => {
                cr.move_to(7.0, 7.0);
                cr.line_to(15.0, 15.0);
                cr.move_to(15.0, 7.0);
                cr.line_to(7.0, 15.0);
            }
            Icon::Arrow => {
                cr.move_to(4.0, 11.0);
                cr.line_to(18.0, 11.0);
                cr.move_to(12.0, 5.0);
                cr.line_to(18.0, 11.0);
                cr.line_to(12.0, 17.0);
            }
            Icon::Chevron(progress) => {
                cr.translate(11., 11.);
                cr.rotate(progress * std::f64::consts::PI);
                cr.move_to(-5., -2.);
                cr.line_to(0., 3.);
                cr.line_to(5., -2.);
            }
            Icon::Copied => {
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                cr.move_to(4., 11.);
                cr.line_to(9., 16.);
                cr.line_to(18., 6.);
            }
            Icon::Copy => {
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                cr.rectangle(8., 8., 10., 10.);
                cr.move_to(5., 14.);
                cr.line_to(3., 14.);
                cr.line_to(3., 3.);
                cr.line_to(14., 3.);
                cr.line_to(14., 5.);
            }
            Icon::ExternalLink => {
                cr.set_line_width(1.1);
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                cr.move_to(2.0, 9.0);
                cr.line_to(9.0, 2.0);
                cr.move_to(2.0, 2.0);
                cr.line_to(9.0, 2.0);
                cr.line_to(9.0, 9.0);
            }
            Icon::Locked => {
                cr.rectangle(4.0, 9.0, 14.0, 10.0);
                cr.new_sub_path();
                cr.arc(
                    11.0,
                    9.0,
                    4.0,
                    std::f64::consts::PI,
                    2.0 * std::f64::consts::PI,
                );
            }
            Icon::Clock | Icon::NoLock => {
                cr.arc(11.0, 11.0, 8.5, 0.0, 2.0 * std::f64::consts::PI);
                cr.move_to(11.0, 6.0);
                cr.line_to(11.0, 11.0);
                cr.line_to(14.0, 13.0);
                if matches!(icon, Icon::NoLock) {
                    cr.move_to(3.5, 3.5);
                    cr.line_to(18.5, 18.5);
                }
            }
        }
        let _ = cr.stroke();
        glib::Propagation::Stop
    });
    (area, state)
}

fn literal_wrap() -> pango::AttrList {
    let attributes = pango::AttrList::new();
    attributes.insert(pango::AttrInt::new_insert_hyphens(false));
    attributes
}

fn make_label(align: Align) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_attributes(Some(&literal_wrap()));
    label.set_line_wrap(true);
    label.set_line_wrap_mode(pango::WrapMode::WordChar);
    label.set_max_width_chars(1);
    label.set_xalign(match align {
        Align::Left => 0.0,
        Align::Center => 0.5,
        Align::Right => 1.0,
    });
    label.set_justify(match align {
        Align::Left => gtk::Justification::Left,
        Align::Center => gtk::Justification::Center,
        Align::Right => gtk::Justification::Right,
    });
    label
}
