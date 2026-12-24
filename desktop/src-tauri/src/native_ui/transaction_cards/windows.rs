use super::{layout::*, Answer, Card, Completion};
use std::rc::Rc;
use std::{
    cell::{Cell, RefCell},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use tauri::{webview::PlatformWebview, Window};
use windows_sys::Win32::{
    Foundation::{
        GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    },
    Graphics::Gdi::*,
    System::{
        LibraryLoader::GetModuleHandleW,
        SystemServices::{SS_NOPREFIX, SS_OWNERDRAW},
    },
    UI::{
        Controls::*,
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
use zeroize::Zeroizing;

const FOCUS_CARD: u32 = WM_APP + 1;
const CLOSE_PICKER: u32 = WM_APP + 2;
const ADDRESS_TIMER: usize = 1;
const COPY_TIMER: usize = 2;

thread_local! {
    static ACTIVE: RefCell<Option<Rc<Dialog>>> = const { RefCell::new(None) };
}

struct Dialog {
    id: usize,
    parent: HWND,
    scrim: HWND,
    surface: HWND,
    scrollbar: HWND,
    card: Card,
    choice: Cell<usize>,
    picker: Cell<bool>,
    copied: Cell<bool>,
    scroll: Cell<i32>,
    dpi: Cell<i32>,
    geometry: RefCell<Option<Layout>>,
    controls: RefCell<Vec<HWND>>,
    views: Vec<(HWND, bool, bool)>,
    previous_focus: HWND,
    edit_font: Cell<HFONT>,
    edit_brush: HBRUSH,
    completion: RefCell<Option<Completion>>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

unsafe fn copy_address(owner: HWND, address: &str) -> bool {
    use windows_sys::Win32::{
        Foundation::GlobalFree,
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        },
    };
    const CF_UNICODETEXT: u32 = 13;
    let text = wide(address);
    let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(text.as_slice()));
    if memory.is_null() {
        return false;
    }
    let ptr = GlobalLock(memory).cast::<u16>();
    if !ptr.is_null() {
        ptr.copy_from_nonoverlapping(text.as_ptr(), text.len());
        GlobalUnlock(memory);
        if OpenClipboard(owner) != 0 {
            let copied =
                EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT, memory).is_null();
            CloseClipboard();
            if copied {
                // Windows owns the allocation after SetClipboardData succeeds.
                return true;
            }
        }
    }
    GlobalFree(memory);
    false
}

fn color(rgb: u32) -> u32 {
    (rgb & 0xff) << 16 | (rgb & 0xff00) | (rgb >> 16)
}

fn last_error(operation: &str) -> String {
    format!("{operation} (Windows error {})", unsafe { GetLastError() })
}

fn current() -> Option<Rc<Dialog>> {
    ACTIVE.with(|active| active.borrow().clone())
}

pub fn show(
    id: usize,
    window: &Window,
    exchange: PlatformWebview,
    card: Card,
    completion: Completion,
) {
    match unsafe { Dialog::new(id, window, exchange, card) } {
        Ok(Some(dialog)) => unsafe {
            *dialog.completion.borrow_mut() = Some(completion);
            ACTIVE.with(|active| *active.borrow_mut() = Some(dialog.clone()));
            if let Err(error) = dialog.begin() {
                dialog.finish(Err(error));
            }
        },
        Ok(None) => {
            let _ = completion.send(Ok(Answer::Cancelled));
        }
        Err(error) => {
            let _ = completion.send(Err(error));
        }
    }
}

pub fn cancel(id: usize) {
    if let Some(dialog) = current().filter(|dialog| dialog.id == id) {
        unsafe {
            dialog.finish(Ok(Answer::Cancelled));
        }
    }
}

pub fn update(id: usize, listing: crate::native_ui::Listing) {
    if let Some(dialog) = current().filter(|dialog| dialog.id == id) {
        dialog.card.set_listing(listing);
        unsafe {
            if let Err(error) = dialog.layout() {
                dialog.finish(Err(error));
            }
        }
    }
}

impl Dialog {
    unsafe fn new(
        id: usize,
        window: &Window,
        exchange: PlatformWebview,
        card: Card,
    ) -> Result<Option<Rc<Self>>, String> {
        let parent = window.hwnd().map_err(|error| error.to_string())?.0 as HWND;
        if IsWindowVisible(parent) == 0 || IsIconic(parent) != 0 {
            return Ok(None);
        }
        if current().is_some() {
            return Err("Another native card is open".into());
        }
        let mut exchange_window = Default::default();
        exchange
            .controller()
            .ParentWindow(&mut exchange_window)
            .map_err(|error| error.to_string())?;
        let exchange_window = exchange_window.0 as HWND;

        // Wry gives each WebView2 controller a direct child container.
        let mut views = Vec::new();
        let mut child = GetWindow(parent, GW_CHILD);
        while !child.is_null() {
            let mut class = [0u16; 32];
            let length = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32);
            if length > 0 && String::from_utf16_lossy(&class[..length as usize]) == "WRY_WEBVIEW" {
                views.push((
                    child,
                    GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE != 0,
                    IsWindowEnabled(child) != 0,
                ));
            }
            child = GetWindow(child, GW_HWNDNEXT);
        }
        if !views.iter().any(|(child, ..)| *child == exchange_window) {
            return Err("Exchange view is outside the wallet window".into());
        }

        let instance = GetModuleHandleW(null());
        let class_name = wide("QubicSwapTransactionCard");
        let class = WNDCLASSW {
            lpfnWndProc: Some(surface_proc),
            hInstance: instance,
            lpszClassName: class_name.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(last_error("Could not register native card"));
        }
        let create_surface = |style, name: &str| {
            CreateWindowExW(
                style,
                class_name.as_ptr(),
                wide(name).as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                0,
                0,
                parent,
                null_mut(),
                instance,
                null(),
            )
        };
        let scrim = create_surface(WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, "");
        if scrim.is_null() {
            return Err(last_error("Could not create native card background"));
        }
        let title = match &card {
            Card::Password { .. } => "Unlock wallet",
            Card::Review(review) => &review.title,
        };
        let surface = create_surface(WS_EX_TOOLWINDOW, title);
        let (rgb, alpha) = card.scrim();
        if surface.is_null() || SetLayeredWindowAttributes(scrim, color(rgb), alpha, LWA_ALPHA) == 0
        {
            let error = last_error("Could not create native transaction card");
            if !surface.is_null() {
                DestroyWindow(surface);
            }
            DestroyWindow(scrim);
            return Err(error);
        }
        let scrollbar = CreateWindowExW(
            0,
            wide("SCROLLBAR").as_ptr(),
            null(),
            WS_CHILD | SBS_VERT as u32,
            0,
            0,
            0,
            0,
            surface,
            null_mut(),
            instance,
            null(),
        );
        let edit_brush = CreateSolidBrush(color(0x111b24));
        if scrollbar.is_null() || edit_brush.is_null() {
            let error = last_error("Could not initialize native card");
            if !edit_brush.is_null() {
                DeleteObject(edit_brush);
            }
            DestroyWindow(surface);
            DestroyWindow(scrim);
            return Err(error);
        }
        let choice = match &card {
            Card::Password { choice, .. } => *choice,
            Card::Review(_) => 0,
        };
        let previous_focus = GetFocus();
        let dialog = Rc::new(Self {
            id,
            parent,
            scrim,
            surface,
            scrollbar,
            card,
            choice: Cell::new(choice),
            picker: Cell::new(false),
            copied: Cell::new(false),
            scroll: Cell::new(0),
            dpi: Cell::new(96),
            geometry: RefCell::new(None),
            controls: RefCell::new(Vec::new()),
            views,
            previous_focus,
            edit_font: Cell::new(null_mut()),
            edit_brush,
            completion: RefCell::new(None),
        });
        for (view, _, _) in &dialog.views {
            EnableWindow(*view, 0);
            ShowWindow(
                *view,
                if *view == exchange_window {
                    SW_SHOWNA
                } else {
                    SW_HIDE
                },
            );
        }
        Ok(Some(dialog))
    }

    unsafe fn begin(&self) -> Result<(), String> {
        if SetWindowSubclass(self.parent, Some(parent_proc), self.id, 0) == 0 {
            return Err(last_error("Could not attach native card to Exchange"));
        }
        if SetWindowSubclass(self.scrollbar, Some(control_proc), self.id, usize::MAX) == 0 {
            return Err(last_error("Could not attach native card scrollbar"));
        }
        self.layout()?;
        ShowWindow(self.scrim, SW_SHOWNOACTIVATE);
        if GetForegroundWindow() == self.parent {
            ShowWindow(self.surface, SW_SHOW);
            self.focus(self.card.initial_focus());
        } else {
            ShowWindow(self.surface, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    fn px(&self, value: i32) -> i32 {
        (value * self.dpi.get() + 48) / 96
    }

    fn logical(&self, value: i32) -> i32 {
        (value * 96 + self.dpi.get() - 1) / self.dpi.get()
    }

    unsafe fn layout(&self) -> Result<(), String> {
        let dpi = GetDpiForWindow(self.parent);
        if dpi == 0 {
            return Err(last_error("Could not read window scale"));
        }
        self.dpi.set(dpi as i32);
        let (width, height, origin) = self.parent_bounds()?;
        let dc = GetDC(self.surface);
        if dc.is_null() {
            return Err(last_error("Could not measure native card"));
        }
        let saved = SaveDC(dc);
        scale_for_rendering(dc);
        let layout = arrange(
            &self.card,
            self.logical(width),
            self.logical(height),
            self.choice.get(),
            self.picker.get(),
            self.copied.get(),
            |text, font, width| self.measure(dc, text, font, width),
        );
        RestoreDC(dc, saved);
        ReleaseDC(self.surface, dc);

        let mut controls = self.controls.borrow_mut();
        for (index, item) in layout.items.iter().enumerate() {
            if controls.len() == index {
                controls.push(self.create_control(item, index)?);
            }
            if item.control == Some(Control::Confirm) {
                EnableWindow(controls[index], self.card.ready().into());
            } else if matches!(item.control, Some(Control::CopyAddress(_))) {
                EnableWindow(
                    controls[index],
                    (self.card.copy_control() == item.control).into(),
                );
            }
            let label = match item.control {
                Some(Control::Password) => continue,
                Some(Control::Close) => "Close",
                Some(Control::Clock) => "Signing lock",
                Some(Control::Timeout(index)) => TIMEOUTS[index],
                _ => item.hint.as_deref().unwrap_or(&item.title),
            };
            let title = item
                .caption
                .as_ref()
                .map_or_else(|| label.to_owned(), |caption| format!("{label}, {caption}"));
            SetWindowTextW(controls[index], wide(&title).as_ptr());
        }
        drop(controls);
        if let Some(entry) = self.control_for(&layout, Control::Password) {
            let font = self.create_font(Font::new(14, false));
            let previous = self.edit_font.replace(font);
            SendMessageW(entry, WM_SETFONT, font as WPARAM, 1);
            let margin = self.px(3) as isize;
            SendMessageW(entry, EM_SETMARGINS, 3, margin | (margin << 16));
            if !previous.is_null() {
                DeleteObject(previous);
            }
        }

        if SetWindowPos(
            self.scrim,
            null_mut(),
            origin.x,
            origin.y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        ) == 0
        {
            return Err(last_error("Could not place native card background"));
        }
        let viewport = layout.viewport;
        if SetWindowPos(
            self.surface,
            null_mut(),
            origin.x + self.px(viewport.x),
            origin.y + self.px(viewport.y),
            self.px(viewport.w),
            self.px(viewport.h),
            SWP_NOACTIVATE | SWP_NOZORDER,
        ) == 0
        {
            return Err(last_error("Could not place native card"));
        }
        *self.geometry.borrow_mut() = Some(layout);
        self.set_scroll(self.scroll.get())?;
        Ok(())
    }

    unsafe fn parent_bounds(&self) -> Result<(i32, i32, POINT), String> {
        let mut area = RECT::default();
        let mut origin = POINT::default();
        if GetClientRect(self.parent, &mut area) == 0
            || ClientToScreen(self.parent, &mut origin) == 0
        {
            return Err(last_error("Could not place native card"));
        }
        Ok((area.right, area.bottom, origin))
    }

    unsafe fn create_control(&self, item: &Item, index: usize) -> Result<HWND, String> {
        let (class, style) = match item.control {
            Some(Control::Password) => ("EDIT", (ES_PASSWORD | ES_AUTOHSCROLL) as u32 | WS_TABSTOP),
            Some(_) => ("BUTTON", BS_OWNERDRAW as u32 | WS_TABSTOP),
            None => ("STATIC", SS_OWNERDRAW | SS_NOPREFIX),
        };
        let window = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | style,
            0,
            0,
            0,
            0,
            self.surface,
            (index + 1) as _,
            GetModuleHandleW(null()),
            null(),
        );
        if window.is_null() {
            return Err(last_error("Could not create native card control"));
        }
        if item.control.is_some()
            && SetWindowSubclass(window, Some(control_proc), self.id, index) == 0
        {
            return Err(last_error("Could not attach native card control"));
        }
        if item.control == Some(Control::Password) {
            SendMessageW(
                window,
                EM_SETCUEBANNER,
                1,
                wide("Enter password").as_ptr() as LPARAM,
            );
        }
        Ok(window)
    }

    unsafe fn set_scroll(&self, requested: i32) -> Result<(), String> {
        let geometry = self.geometry.borrow();
        let layout = geometry.as_ref().ok_or("Native card has no layout")?;
        let max = (layout.content_height - layout.viewport.h).max(0);
        let scroll = requested.clamp(0, max);
        self.scroll.set(scroll);

        // Only the card and popover are opaque. The rest shows the owned scrim.
        let list = layout.offer.filter(|list| list.visible < list.height());
        let body = self.round_region(layout.card, 16, if list.is_some() { 0 } else { scroll });
        if let Some(rect) = layout.picker {
            let panel = self.round_region(
                Rect::new(rect.x, rect.y + 12, rect.w, rect.h - 12),
                8,
                scroll,
            );
            let pointer = self.pointer_region(layout, rect);
            CombineRgn(body, body, panel, RGN_OR);
            CombineRgn(body, body, pointer, RGN_OR);
            DeleteObject(panel);
            DeleteObject(pointer);
        }
        if SetWindowRgn(self.surface, body, 1) == 0 {
            DeleteObject(body);
            return Err(last_error("Could not shape native card"));
        }
        for (index, &hwnd) in self.controls.borrow().iter().enumerate() {
            if let Some(item) = layout.items.get(index) {
                let mut rect = item.rect;
                rect.h = item.visible_height();
                if rect.h == 0 {
                    ShowWindow(hwnd, SW_HIDE);
                    continue;
                }
                if item.control == Some(Control::Password) {
                    rect = Rect::new(rect.x + 12, rect.y + 15, rect.w - 24, rect.h - 23);
                }
                let offset = match list {
                    Some(list) if rect.y < list.top() => 0,
                    Some(list) if !list.contains(rect) => max,
                    _ => scroll,
                };
                if let Some(group) = layout.offer.filter(|group| group.contains(rect)) {
                    // Clip child windows at the edges of the scrolling asset list.
                    let top = self.px(group.top()) - self.px(rect.y - offset);
                    let height = self.px(rect.h);
                    let region = CreateRectRgn(
                        0,
                        top.clamp(0, height),
                        self.px(rect.w),
                        (top + self.px(group.visible)).clamp(0, height),
                    );
                    if SetWindowRgn(hwnd, region, 0) == 0 {
                        DeleteObject(region);
                        return Err(last_error("Could not clip offer row"));
                    }
                }
                if SetWindowPos(
                    hwnd,
                    null_mut(),
                    self.px(rect.x),
                    self.px(rect.y - offset),
                    self.px(rect.w),
                    self.px(rect.h),
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                ) == 0
                {
                    return Err(last_error("Could not place native card control"));
                }
                InvalidateRect(hwnd, null(), 0);
            } else {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        if max > 0 {
            let (top, page) =
                list.map_or((0, layout.viewport.h), |list| (list.top(), list.visible));
            let info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: max + page - 1,
                nPage: page as u32,
                nPos: scroll,
                nTrackPos: 0,
            };
            SetScrollInfo(self.scrollbar, SB_CTL, &info, 1);
            SetWindowPos(
                self.scrollbar,
                HWND_TOP,
                self.px(layout.card.w - 13),
                self.px(top + 8),
                self.px(12),
                self.px((page - 16).max(1)),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        } else {
            ShowWindow(self.scrollbar, SW_HIDE);
        }
        InvalidateRect(self.surface, null(), 0);
        Ok(())
    }

    unsafe fn scroll_to(&self, mut rect: Rect) {
        let geometry = self.geometry.borrow();
        let layout = geometry.as_ref().unwrap();
        let visible = if let Some(list) = layout.offer.filter(|list| list.visible < list.height()) {
            if !list.contains(rect) {
                return;
            }
            rect.y -= list.top();
            list.visible
        } else {
            layout.viewport.h
        };
        let scroll = self.scroll.get();
        let next = if rect.h > visible || rect.y < scroll {
            rect.y
        } else if rect.bottom() > scroll + visible {
            rect.bottom() - visible
        } else {
            scroll
        };
        if next != scroll {
            self.scroll_or_end(next);
        }
    }

    unsafe fn scroll_or_end(&self, value: i32) {
        if let Err(error) = self.set_scroll(value) {
            self.finish(Err(error));
        }
    }

    fn control_for(&self, layout: &Layout, role: Control) -> Option<HWND> {
        let index = layout
            .items
            .iter()
            .position(|item| item.control == Some(role))?;
        self.controls.borrow().get(index).copied()
    }

    unsafe fn focused(&self) -> Option<Control> {
        let hwnd = GetFocus();
        let index = self
            .controls
            .borrow()
            .iter()
            .position(|control| *control == hwnd)?;
        self.geometry.borrow().as_ref()?.items.get(index)?.control
    }

    unsafe fn focus(&self, role: Control) {
        let hit = self.geometry.borrow().as_ref().and_then(|layout| {
            let rect = layout
                .items
                .iter()
                .find(|item| item.control == Some(role))?
                .rect;
            Some((rect, self.control_for(layout, role)?))
        });
        if let Some((rect, hwnd)) = hit {
            self.scroll_to(rect);
            SetFocus(hwnd);
        }
    }

    unsafe fn contain_focus(&self) {
        if self.focused().is_none() {
            self.focus(self.card.initial_focus());
        }
    }

    unsafe fn set_picker(&self, open: bool, focus: bool) {
        if self.picker.replace(open) == open {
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
            let picker = self
                .geometry
                .borrow()
                .as_ref()
                .and_then(|layout| layout.picker);
            if let Some(picker) = picker {
                self.scroll_to(picker);
            }
        }
    }

    unsafe fn key(&self, key: u16) -> bool {
        use Control::*;
        let focused = self.focused();
        match key {
            VK_ESCAPE => {
                if self.picker.get() {
                    self.set_picker(false, true);
                } else {
                    self.finish(Ok(Answer::Cancelled));
                }
            }
            VK_TAB => {
                let backwards = GetKeyState(VK_SHIFT as i32) < 0;
                self.focus(shift_focus(
                    &self.card,
                    focused,
                    backwards,
                    self.picker.get(),
                ));
            }
            VK_RETURN => match focused {
                Some(Password) => self.activate(Confirm),
                Some(
                    control @ (Issuer | ToggleAddress(_) | CopyAddress(_) | Clock | Timeout(_)),
                ) => self.activate(control),
                _ => {}
            },
            _ => return false,
        }
        true
    }

    unsafe fn layout_address(&self) {
        if let Err(error) = self.layout() {
            self.finish(Err(error));
        } else if !self.card.animating_address() {
            KillTimer(self.surface, ADDRESS_TIMER);
            if let Some(control) = self.card.copy_control() {
                let geometry = self.geometry.borrow();
                if let Some(panel) = geometry.as_ref().and_then(|layout| {
                    layout
                        .items
                        .iter()
                        .find(|item| item.control == Some(control))
                }) {
                    self.scroll_to(panel.rect);
                }
            }
        }
    }

    unsafe fn activate(&self, control: Control) {
        match control {
            Control::Issuer => self.card.open_issuer(),
            Control::ToggleAddress(index) => {
                let Card::Review(review) = &self.card else {
                    return;
                };
                let mut animate = 0i32;
                SystemParametersInfoW(
                    SPI_GETCLIENTAREAANIMATION,
                    0,
                    (&mut animate as *mut i32).cast(),
                    0,
                );
                self.copied.set(false);
                review.toggle_address(index, animate != 0);
                if self.card.animating_address()
                    && SetTimer(self.surface, ADDRESS_TIMER, 16, None) == 0
                {
                    review.address_motion.set(None);
                }
                self.layout_address();
            }
            Control::CopyAddress(_) => {
                if let Some(address) = self.card.expanded_address(control) {
                    self.copied.set(
                        copy_address(self.surface, address)
                            && SetTimer(self.surface, COPY_TIMER, COPY_FEEDBACK_MS, None) != 0,
                    );
                    if let Err(error) = self.layout() {
                        self.finish(Err(error));
                    }
                }
            }
            Control::Cancel | Control::Close => self.finish(Ok(Answer::Cancelled)),
            Control::Clock => self.set_picker(!self.picker.get(), true),
            Control::Timeout(choice) => {
                self.choice.set(choice);
                self.set_picker(false, true);
            }
            Control::Confirm => {
                let entry = self
                    .geometry
                    .borrow()
                    .as_ref()
                    .and_then(|layout| self.control_for(layout, Control::Password));
                match entry {
                    Some(entry) => self.finish(
                        read_password(entry)
                            .map(|password| Answer::Password(password, self.choice.get())),
                    ),
                    None => self.finish(Ok(Answer::Approved)),
                }
            }
            Control::Password => {}
        }
    }

    unsafe fn finish(&self, result: Result<Answer, String>) {
        let Some(completion) = self.completion.borrow_mut().take() else {
            return;
        };
        let foreground = GetForegroundWindow();
        let restore_focus = foreground == self.parent || foreground == self.surface;
        ACTIVE.with(|active| active.borrow_mut().take());
        RemoveWindowSubclass(self.parent, Some(parent_proc), self.id);
        if let Some(entry) = self
            .geometry
            .borrow()
            .as_ref()
            .and_then(|layout| self.control_for(layout, Control::Password))
        {
            SetWindowTextW(entry, [0u16].as_ptr());
        }
        DestroyWindow(self.surface);
        DestroyWindow(self.scrim);
        let font = self.edit_font.get();
        if !font.is_null() {
            DeleteObject(font);
        }
        DeleteObject(self.edit_brush);
        for &(view, visible, enabled) in &self.views {
            if IsWindow(view) != 0 {
                EnableWindow(view, i32::from(enabled));
                ShowWindow(view, if visible { SW_SHOWNA } else { SW_HIDE });
            }
        }
        if restore_focus
            && IsWindowVisible(self.parent) != 0
            && IsIconic(self.parent) == 0
            && IsWindowVisible(self.previous_focus) != 0
            && IsWindowEnabled(self.previous_focus) != 0
            && (self.previous_focus == self.parent
                || IsChild(self.parent, self.previous_focus) != 0)
        {
            SetFocus(self.previous_focus);
        }
        let _ = completion.send(result);
    }

    unsafe fn round_region(&self, rect: Rect, radius: i32, scroll: i32) -> HRGN {
        CreateRoundRectRgn(
            self.px(rect.x),
            self.px(rect.y - scroll),
            self.px(rect.x + rect.w) + 1,
            self.px(rect.bottom() - scroll) + 1,
            self.px(radius * 2),
            self.px(radius * 2),
        )
    }

    unsafe fn pointer_region(&self, layout: &Layout, rect: Rect) -> HRGN {
        let x = rect.x + layout.picker_anchor;
        let y = rect.y - self.scroll.get();
        let points = [
            POINT {
                x: self.px(x - 13),
                y: self.px(y + 13),
            },
            POINT {
                x: self.px(x),
                y: self.px(y),
            },
            POINT {
                x: self.px(x + 13),
                y: self.px(y + 13),
            },
        ];
        CreatePolygonRgn(points.as_ptr(), points.len() as i32, WINDING)
    }

    unsafe fn paint(&self, window: HWND) {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint);
        if window == self.scrim {
            fill(dc, &paint.rcPaint, self.card.scrim().0);
        } else if let Ok(layout) = self.geometry.try_borrow() {
            if let Some(layout) = layout.as_ref() {
                let scroll = if layout
                    .offer
                    .is_some_and(|list| list.visible < list.height())
                {
                    0
                } else {
                    self.scroll.get()
                };
                let border = if matches!(self.card, Card::Password { .. }) {
                    0x2b3742
                } else {
                    0x2c3237
                };
                self.rounded(dc, layout.card, 16, scroll, self.card.background(), border);
                if let Some(list) = layout.offer {
                    let saved = SaveDC(dc);
                    let top = self.px(list.top() - scroll);
                    IntersectClipRect(
                        dc,
                        0,
                        top,
                        self.px(layout.card.w),
                        top + self.px(list.visible),
                    );
                    for side in list.sides {
                        self.rounded(dc, side, 10, self.scroll.get(), 0x181d21, 0x353b41);
                    }
                    RestoreDC(dc, saved);
                }
                if let Some(item) = layout
                    .items
                    .iter()
                    .find(|item| item.control == Some(Control::Password))
                {
                    let border = if self.focused() == Some(Control::Password) {
                        ACCENT
                    } else {
                        item.border.unwrap()
                    };
                    self.rounded(
                        dc,
                        item.rect,
                        item.radius,
                        scroll,
                        item.fill.unwrap(),
                        border,
                    );
                }
                if let Some(picker) = layout.picker {
                    let region = self.pointer_region(layout, picker);
                    let brush = CreateSolidBrush(color(PICKER_BG));
                    FillRgn(dc, region, brush);
                    DeleteObject(brush);
                    DeleteObject(region);
                    self.rounded(
                        dc,
                        Rect::new(picker.x, picker.y + 12, picker.w, picker.h - 12),
                        8,
                        scroll,
                        PICKER_BG,
                        0x52616e,
                    );
                }
            }
        }
        EndPaint(window, &paint);
    }

    unsafe fn rounded(&self, dc: HDC, rect: Rect, radius: i32, scroll: i32, rgb: u32, border: u32) {
        let brush = CreateSolidBrush(color(rgb));
        let pen = CreatePen(PS_SOLID, self.px(1).max(1), color(border));
        let previous_pen = SelectObject(dc, pen);
        let previous_brush = SelectObject(dc, brush);
        RoundRect(
            dc,
            self.px(rect.x),
            self.px(rect.y - scroll),
            self.px(rect.x + rect.w),
            self.px(rect.bottom() - scroll),
            self.px(radius * 2),
            self.px(radius * 2),
        );
        SelectObject(dc, previous_brush);
        SelectObject(dc, previous_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }

    unsafe fn draw_item(&self, draw: &DRAWITEMSTRUCT) {
        let Ok(layout) = self.geometry.try_borrow() else {
            return;
        };
        let Some(layout) = layout.as_ref() else {
            return;
        };
        let Some(item) = (draw.CtlID as usize)
            .checked_sub(1)
            .and_then(|i| layout.items.get(i))
        else {
            return;
        };
        let area = draw.rcItem;
        let focused = draw.itemState & ODS_FOCUS != 0;
        let panel = if layout.picker.is_some_and(|picker| item.rect.y >= picker.y) {
            PICKER_BG
        } else if layout
            .offer
            .is_some_and(|list| (list.sides[0].y..list.sides[1].bottom()).contains(&item.rect.y))
        {
            0x181d21
        } else {
            self.card.background()
        };

        // Smooth the text, icons and curves together. The password stays in its native EDIT.
        let (w, h) = (area.right, area.bottom);
        let dc = draw.hDC;
        let buffer = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, w * RENDER_SCALE, h * RENDER_SCALE);
        if !buffer.is_null() && !bitmap.is_null() {
            let previous = SelectObject(buffer, bitmap);
            scale_for_rendering(buffer);
            self.paint_item(buffer, area, item, panel, focused);
            SetMapMode(buffer, MM_TEXT);
            let mode = SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, null_mut());
            if let Some(opacity) = item.reveal.filter(|&p| p < 1.0) {
                fill(dc, &area, panel);
                let blend = BLENDFUNCTION {
                    SourceConstantAlpha: (255.0 * opacity) as u8,
                    ..Default::default()
                };
                GdiAlphaBlend(
                    dc,
                    0,
                    0,
                    w,
                    h,
                    buffer,
                    0,
                    0,
                    w * RENDER_SCALE,
                    h * RENDER_SCALE,
                    blend,
                );
            } else {
                StretchBlt(
                    dc,
                    0,
                    0,
                    w,
                    h,
                    buffer,
                    0,
                    0,
                    w * RENDER_SCALE,
                    h * RENDER_SCALE,
                    SRCCOPY,
                );
            }
            SetStretchBltMode(dc, mode);
            SelectObject(buffer, previous);
        } else {
            self.paint_item(dc, area, item, panel, focused);
        }
        DeleteObject(bitmap);
        DeleteDC(buffer);
    }

    unsafe fn paint_item(&self, dc: HDC, area: RECT, item: &Item, panel: u32, focused: bool) {
        // The child window clips the panel while its contents stay full size.
        let area = if item.reveal.is_some() {
            RECT {
                bottom: self.px(item.rect.h),
                ..area
            }
        } else {
            area
        };
        fill(dc, &area, panel);
        if item.radius > 0 || focused {
            let rgb = item.fill.unwrap_or(panel);
            let border = if focused {
                ACCENT
            } else {
                item.border.unwrap_or(rgb)
            };
            let rect = Rect::new(0, 0, self.logical(area.right), self.logical(area.bottom));
            self.rounded(dc, rect, item.radius.max(4), 0, rgb, border);
        } else if let Some(rgb) = item.fill {
            fill(dc, &area, rgb);
        }
        let mut text_area = area;
        if let Some(icon) = item.icon {
            let icon_size = self.px(if matches!(icon, Icon::ExternalLink) {
                11
            } else {
                22
            });
            let circle_y = (area.bottom - icon_size) / 2;
            let x = match item.control {
                Some(Control::Close) => (area.right - icon_size) / 2,
                Some(Control::Clock) => {
                    let width = self.with_font(dc, item.font, || text_size(dc, &item.title).cx);
                    let x = ((area.right - icon_size - self.px(4) - width) / 2).max(0);
                    text_area.left = x + icon_size + self.px(4);
                    text_area.right = text_area.left + width;
                    x
                }
                Some(Control::ToggleAddress(_)) => {
                    text_area.right -= icon_size + self.px(4);
                    area.right - icon_size
                }
                Some(Control::CopyAddress(_)) => {
                    text_area.left += self.px(12);
                    text_area.right -= self.px(44);
                    area.right - self.px(12) - icon_size
                }
                Some(Control::Issuer) => {
                    text_area.right -= icon_size + self.px(4);
                    area.right - self.px(6) - icon_size
                }
                Some(Control::Confirm) => {
                    text_area.left += self.px(18);
                    text_area.right -= self.px(40);
                    area.right - self.px(17) - icon_size
                }
                _ => {
                    text_area.top += self.px(24);
                    (area.right - icon_size) / 2
                }
            };
            let y = if matches!(item.control, Some(Control::Timeout(_))) {
                self.px(4)
            } else {
                circle_y
            };
            self.draw_icon(dc, icon, x, y, item.icon_color());
        }
        if item.title.is_empty() {
            return;
        }
        let line_width = text_area.right - text_area.left;
        let title_h = self.text_height(dc, &item.title, item.font, line_width);
        let caption_font = Font::new(11, false);
        let caption_h = item.caption.as_ref().map_or(0, |text| {
            self.text_height(dc, text, caption_font, line_width)
        });
        text_area.top += ((area.bottom - text_area.top - title_h - caption_h) / 2).max(0);
        if matches!(item.control, Some(Control::CopyAddress(_))) && item.reveal.is_none() {
            self.with_font(dc, item.font, || {
                SetBkMode(dc, TRANSPARENT as i32);
                let h = text_size(dc, "Mg").cy;
                let mut index = 0;
                for (row, line) in wrap_text(dc, &item.title, line_width.max(1))
                    .iter()
                    .enumerate()
                {
                    let mut x = text_area.left;
                    for group in line.split_whitespace() {
                        SetTextColor(
                            dc,
                            color(if index == 0 || index == 11 {
                                ISSUER_CYAN
                            } else {
                                WHITE
                            }),
                        );
                        let text = wide(group);
                        TextOutW(
                            dc,
                            x,
                            text_area.top + h * row as i32,
                            text.as_ptr(),
                            text.len() as i32 - 1,
                        );
                        x += text_size(dc, group).cx + text_size(dc, " ").cx;
                        index += 1;
                    }
                }
            });
            return;
        }
        self.draw_text(
            dc,
            &item.title,
            item.font,
            item.color,
            item.align,
            text_area,
        );
        if item.control == Some(Control::Clock) {
            let y = text_area.top + title_h - self.px(2);
            let underline = RECT {
                top: y,
                bottom: y + self.px(1),
                ..text_area
            };
            fill(dc, &underline, item.color);
        }
        if let Some(caption) = &item.caption {
            text_area.top += title_h;
            self.draw_text(
                dc,
                caption,
                caption_font,
                if self.card.ready() {
                    CAPTION
                } else {
                    disabled(CAPTION)
                },
                Align::Center,
                text_area,
            );
        }
    }

    unsafe fn draw_icon(&self, dc: HDC, icon: Icon, x: i32, y: i32, rgb: u32) {
        let stroke = if matches!(icon, Icon::ExternalLink) {
            1
        } else {
            2
        };
        let pen = CreatePen(PS_SOLID, self.px(stroke).max(1), color(rgb));
        let old_pen = SelectObject(dc, pen);
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let point = |px, py| POINT {
            x: x + self.px(px),
            y: y + self.px(py),
        };
        let line = |points: &[(i32, i32)]| {
            let points: Vec<_> = points.iter().map(|&(x, y)| point(x, y)).collect();
            Polyline(dc, points.as_ptr(), points.len() as i32);
        };
        let shape = |left, top, right, bottom| {
            (
                x + self.px(left),
                y + self.px(top),
                x + self.px(right),
                y + self.px(bottom),
            )
        };
        match icon {
            Icon::Close => {
                line(&[(7, 7), (15, 15)]);
                line(&[(15, 7), (7, 15)]);
            }
            Icon::Arrow => {
                line(&[(4, 11), (18, 11)]);
                line(&[(12, 5), (18, 11), (12, 17)]);
            }
            Icon::Chevron(progress) => {
                let (sin, cos) = (progress * std::f64::consts::PI).sin_cos();
                let points = [(-5., -2.), (0., 3.), (5., -2.)].map(|(x, y)| {
                    (
                        11 + (x * cos - y * sin).round() as i32,
                        11 + (x * sin + y * cos).round() as i32,
                    )
                });
                line(&points);
            }
            Icon::Copied => line(&[(4, 11), (9, 16), (18, 6)]),
            Icon::Copy => {
                let (x1, y1, x2, y2) = shape(8, 8, 19, 19);
                RoundRect(dc, x1, y1, x2, y2, self.px(3), self.px(3));
                line(&[(5, 14), (3, 14), (3, 3), (14, 3), (14, 5)]);
            }
            Icon::ExternalLink => {
                line(&[(2, 9), (9, 2)]);
                line(&[(2, 2), (9, 2), (9, 9)]);
            }
            Icon::Locked => {
                let (x1, y1, x2, y2) = shape(4, 9, 18, 19);
                RoundRect(dc, x1, y1, x2, y2, self.px(3), self.px(3));
                let (x1, y1, x2, y2) = shape(7, 4, 15, 14);
                Arc(dc, x1, y1, x2, y2, x2, y + self.px(9), x1, y + self.px(9));
            }
            Icon::Clock | Icon::NoLock => {
                let (x1, y1, x2, y2) = shape(2, 2, 20, 20);
                Ellipse(dc, x1, y1, x2, y2);
                line(&[(11, 6), (11, 11), (14, 13)]);
                if matches!(icon, Icon::NoLock) {
                    line(&[(4, 4), (18, 18)]);
                }
            }
        }
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        DeleteObject(pen);
    }

    unsafe fn create_font(&self, font: Font) -> HFONT {
        CreateFontW(
            -self.px(font.size).max(1),
            0,
            0,
            0,
            if font.bold { 700 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            DEFAULT_PITCH as u32,
            // Arial shares the GTK card's Liberation Sans metrics.
            wide(if font.mono { "Consolas" } else { "Arial" }).as_ptr(),
        )
    }

    unsafe fn with_font<T>(&self, dc: HDC, font: Font, call: impl FnOnce() -> T) -> T {
        let font = self.create_font(font);
        let previous = SelectObject(dc, font);
        let result = call();
        SelectObject(dc, previous);
        DeleteObject(font);
        result
    }

    unsafe fn measure(&self, dc: HDC, text: &str, font: Font, width: i32) -> (i32, i32) {
        let size = if width == 0 {
            self.with_font(dc, font, || text_size(dc, text))
        } else {
            SIZE {
                cx: self.px(width),
                cy: self.text_height(dc, text, font, self.px(width)),
            }
        };
        (self.logical(size.cx), self.logical(size.cy).max(1))
    }

    unsafe fn text_height(&self, dc: HDC, text: &str, font: Font, width: i32) -> i32 {
        self.with_font(dc, font, || {
            let lines = wrap_text(dc, text, width.max(1));
            text_size(dc, "Mg").cy * lines.len() as i32
        })
    }

    unsafe fn draw_text(
        &self,
        dc: HDC,
        text: &str,
        font: Font,
        rgb: u32,
        align: Align,
        area: RECT,
    ) {
        self.with_font(dc, font, || {
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, color(rgb));
            let height = text_size(dc, "Mg").cy;
            for (index, line) in wrap_text(dc, text, (area.right - area.left).max(1))
                .iter()
                .enumerate()
            {
                let text = wide(line);
                let mut rect = RECT {
                    top: area.top + height * index as i32,
                    ..area
                };
                let align = match align {
                    Align::Left => DT_LEFT,
                    Align::Right => DT_RIGHT,
                    Align::Center => DT_CENTER,
                };
                DrawTextW(
                    dc,
                    text.as_ptr(),
                    text.len() as i32 - 1,
                    &mut rect,
                    DT_SINGLELINE | DT_NOPREFIX | align,
                );
            }
        });
    }
}

const RENDER_SCALE: i32 = 4;

unsafe fn scale_for_rendering(dc: HDC) {
    SetMapMode(dc, MM_ANISOTROPIC);
    SetWindowExtEx(dc, 1, 1, null_mut());
    SetViewportExtEx(dc, RENDER_SCALE, RENDER_SCALE, null_mut());
}

unsafe fn text_size(dc: HDC, text: &str) -> SIZE {
    let text = wide(text);
    let mut size = SIZE::default();
    GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32 - 1, &mut size);
    size
}

unsafe fn wrap_text(dc: HDC, content: &str, width: i32) -> Vec<&str> {
    let mut lines = Vec::new();
    for mut text in content.split('\n') {
        while text_size(dc, text).cx > width {
            let mut fitting = 0;
            let mut space = None;
            for (index, character) in text.char_indices() {
                if index > 0 && text_size(dc, &text[..index]).cx > width {
                    break;
                }
                if character.is_whitespace() && index > 0 {
                    space = Some(index);
                }
                fitting = index;
            }
            let split = space.unwrap_or(fitting);
            let split = if split == 0 {
                text.chars().next().unwrap().len_utf8()
            } else {
                split
            };
            lines.push(&text[..split]);
            text = text[split..].trim_start_matches(' ');
        }
        lines.push(text);
    }
    lines
}

unsafe fn fill(dc: HDC, area: &RECT, rgb: u32) {
    let brush = CreateSolidBrush(color(rgb));
    FillRect(dc, area, brush);
    DeleteObject(brush);
}

unsafe fn read_password(entry: HWND) -> Result<Zeroizing<String>, String> {
    let mut utf16 = Zeroizing::new(vec![0u16; GetWindowTextLengthW(entry) as usize + 1]);
    let count = GetWindowTextW(entry, utf16.as_mut_ptr(), utf16.len() as i32) as usize;
    let mut password = Zeroizing::new(String::with_capacity(count * 3));
    for ch in char::decode_utf16(utf16[..count].iter().copied()) {
        password.push(ch.map_err(|_| "Native password entry returned invalid text")?);
    }
    Ok(password)
}

unsafe extern "system" fn parent_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if let Some(dialog) = current().filter(|dialog| dialog.id == id) {
        if matches!(message, WM_CLOSE | WM_DESTROY | WM_NCDESTROY)
            || (message == WM_SHOWWINDOW && w == 0)
            || (message == WM_SIZE && w == SIZE_MINIMIZED as usize)
        {
            dialog.finish(Ok(Answer::Cancelled));
        } else if matches!(message, WM_SETFOCUS | WM_ACTIVATE) {
            PostMessageW(dialog.surface, FOCUS_CARD, 0, 0);
        } else if matches!(message, WM_WINDOWPOSCHANGED | WM_DPICHANGED) {
            let result = DefSubclassProc(window, message, w, l);
            if IsWindowVisible(window) == 0 || IsIconic(window) != 0 {
                dialog.finish(Ok(Answer::Cancelled));
            } else if let Err(error) = dialog.layout() {
                dialog.finish(Err(error));
            }
            return result;
        }
    }
    DefSubclassProc(window, message, w, l)
}

unsafe extern "system" fn control_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    index: usize,
) -> LRESULT {
    if let Some(dialog) = current().filter(|dialog| dialog.id == id) {
        match message {
            WM_KEYDOWN if dialog.key(w as u16) => return 0,
            WM_CHAR if matches!(w as u16, VK_TAB | VK_RETURN | VK_ESCAPE) => return 0,
            WM_MOUSEWHEEL => {
                dialog.scroll_or_end(dialog.scroll.get() - ((w >> 16) as i16 as i32) * 48 / 120);
                return 0;
            }
            // Keep the control in place until the native button processes mouse-up.
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP if dialog.picker.get() => {
                let control = dialog
                    .geometry
                    .borrow()
                    .as_ref()
                    .and_then(|layout| layout.items.get(index)?.control);
                if !matches!(control, Some(Control::Clock | Control::Timeout(_))) {
                    PostMessageW(dialog.surface, CLOSE_PICKER, 0, 0);
                }
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                InvalidateRect(dialog.surface, null(), 0);
            }
            _ => {}
        }
    }
    DefSubclassProc(window, message, w, l)
}

unsafe extern "system" fn surface_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if let Some(dialog) =
        current().filter(|dialog| dialog.surface == window || dialog.scrim == window)
    {
        let scrim = window == dialog.scrim;
        match message {
            WM_TIMER if !scrim && w == COPY_TIMER => {
                KillTimer(window, COPY_TIMER);
                if dialog.copied.replace(false) {
                    if let Err(error) = dialog.layout() {
                        dialog.finish(Err(error));
                    }
                }
                return 0;
            }
            WM_TIMER if !scrim && w == ADDRESS_TIMER => {
                dialog.layout_address();
                return 0;
            }
            WM_MOUSEACTIVATE if scrim => return MA_NOACTIVATE as LRESULT,
            WM_PAINT => {
                dialog.paint(window);
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_CLOSE => {
                dialog.finish(Ok(Answer::Cancelled));
                return 0;
            }
            WM_KEYDOWN if dialog.key(w as u16) => return 0,
            WM_MOUSEWHEEL => {
                dialog.scroll_or_end(dialog.scroll.get() - ((w >> 16) as i16 as i32) * 48 / 120);
                return 0;
            }
            WM_VSCROLL => {
                let mut info = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_ALL,
                    ..zeroed()
                };
                GetScrollInfo(dialog.scrollbar, SB_CTL, &mut info);
                let next = match w as i32 & 0xffff {
                    SB_LINEUP => info.nPos - 24,
                    SB_LINEDOWN => info.nPos + 24,
                    SB_PAGEUP => info.nPos - info.nPage as i32,
                    SB_PAGEDOWN => info.nPos + info.nPage as i32,
                    SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos,
                    SB_TOP => 0,
                    SB_BOTTOM => info.nMax,
                    _ => info.nPos,
                };
                dialog.scroll_or_end(next);
                return 0;
            }
            WM_COMMAND if (w >> 16) as u32 == BN_CLICKED => {
                let control = dialog.geometry.borrow().as_ref().and_then(|layout| {
                    layout
                        .items
                        .get((w as u16 as usize).checked_sub(1)?)?
                        .control
                });
                if let Some(control) = control {
                    dialog.activate(control);
                }
                return 0;
            }
            WM_CTLCOLOREDIT => {
                let dc = w as HDC;
                SetTextColor(dc, color(WHITE));
                SetBkColor(dc, color(0x111b24));
                return dialog.edit_brush as LRESULT;
            }
            WM_DRAWITEM => {
                dialog.draw_item(&*(l as *const DRAWITEMSTRUCT));
                return 1;
            }
            WM_ACTIVATE if !scrim && (w as u16 as u32) != WA_INACTIVE => {
                dialog.contain_focus();
            }
            FOCUS_CARD => {
                if GetForegroundWindow() == dialog.parent {
                    SetActiveWindow(dialog.surface);
                    dialog.contain_focus();
                }
                return 0;
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                if !dialog.picker.get() {
                    return 0;
                }
                if !scrim {
                    let x = dialog.logical(l as u16 as i16 as i32);
                    let y = dialog.logical((l >> 16) as i16 as i32) + dialog.scroll.get();
                    let inside = dialog
                        .geometry
                        .borrow()
                        .as_ref()
                        .and_then(|layout| layout.picker)
                        .is_some_and(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.bottom());
                    if inside {
                        return 0;
                    }
                }
                dialog.set_picker(false, false);
                return 0;
            }
            CLOSE_PICKER => {
                dialog.set_picker(false, false);
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(window, message, w, l)
}
