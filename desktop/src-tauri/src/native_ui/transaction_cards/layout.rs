//! Geometry and colors follow the AppKit cards in logical pixels.

use super::Card;
use crate::native_ui::{
    offer::Offer,
    presentation::{Review, Side},
    Listing,
};

pub const TIMEOUTS: [&str; 6] = [
    "Each transaction",
    "2 minutes",
    "5 minutes",
    "30 minutes",
    "24 hours",
    "Until sign-out",
];
const SHORT_TIMEOUTS: [&str; 6] = ["Each transaction", "2m", "5m", "30m", "24h", "Sign-out"];
#[cfg(target_os = "windows")]
const HELP: &str =
    "Until sign-out disables the inactivity timer. Screen lock and sleep still lock signing.";
#[cfg(target_os = "linux")]
const HELP: &str = "Until sign-out disables the inactivity timer. Sleep locks signing. Screen lock only locks signing if your desktop reports it to logind.";
pub const WHITE: u32 = 0xf8f9fa;
pub const ISSUER_CYAN: u32 = 0x66f6ff;
pub const COPY_FEEDBACK_MS: u32 = 1500;
pub const ACCENT: u32 = 0x36bed5;
pub const BUY: u32 = 0x28a745;
pub const SELL: u32 = 0xff6b6b;
pub const PASSWORD_BG: u32 = 0x101820;
pub const REVIEW_BG: u32 = 0x1f2429;
pub const PICKER_BG: u32 = 0x131b22;
pub const CAPTION: u32 = 0xf3eeee;

/// The Exchange's 60% disabled opacity over the review card.
pub fn disabled(rgb: u32) -> u32 {
    let mix =
        |shift: u32| ((rgb >> shift & 0xff) * 3 + (REVIEW_BG >> shift & 0xff) * 2) / 5 << shift;
    mix(16) | mix(8) | mix(0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x,
            y,
            w: w.max(1),
            h: h.max(1),
        }
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Password,
    Close,
    Issuer,
    ToggleAddress(usize),
    CopyAddress(usize),
    Cancel,
    Confirm,
    Clock,
    Timeout(usize),
}

#[derive(Clone, Copy, Default)]
pub struct Font {
    pub size: i32,
    pub bold: bool,
    pub mono: bool,
}

impl Font {
    pub fn new(size: i32, bold: bool) -> Self {
        Self {
            size,
            bold,
            mono: false,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy)]
pub enum Icon {
    Close,
    Clock,
    Locked,
    NoLock,
    Arrow,
    ExternalLink,
    Chevron(f64),
    Copy,
    Copied,
}

pub struct Item {
    pub control: Option<Control>,
    pub title: String,
    pub font: Font,
    pub color: u32,
    pub fill: Option<u32>,
    pub border: Option<u32>,
    pub radius: i32,
    pub rect: Rect,
    pub align: Align,
    pub caption: Option<String>,
    pub hint: Option<String>,
    pub icon: Option<Icon>,
    pub reveal: Option<f64>,
}

// The header, fees and actions stay outside the scrollable offer list.
#[derive(Clone, Copy, Default)]
pub struct OfferList {
    top: i32,
    pub sides: [Rect; 2],
    pub visible: i32,
}

impl OfferList {
    pub fn top(self) -> i32 {
        self.top
    }

    pub fn height(self) -> i32 {
        self.sides[1].bottom() - self.top()
    }

    pub fn contains(self, rect: Rect) -> bool {
        (self.top()..self.sides[1].bottom()).contains(&rect.y)
    }
}

pub struct Layout {
    pub offer: Option<OfferList>,
    pub viewport: Rect,
    pub card: Rect,
    pub picker: Option<Rect>,
    pub picker_anchor: i32,
    pub content_height: i32,
    pub items: Vec<Item>,
}

pub fn shift_focus(
    card: &Card,
    current: Option<Control>,
    backwards: bool,
    picker: bool,
) -> Control {
    use Control::*;
    let mut controls = match card {
        Card::Password { .. } => vec![Password, Cancel, Confirm],
        Card::Review(review) => {
            let mut order = vec![Close];
            if review.issuer.is_some() {
                order.push(Issuer);
            }
            for (index, _) in review.addresses().enumerate() {
                order.push(ToggleAddress(index));
                if review.expanded.get() == Some(index) {
                    order.push(review.copy_control(index));
                }
            }
            order.extend([Cancel, Confirm]);
            order
        }
    };
    if !card.ready() {
        controls.retain(|control| *control != Confirm);
    }
    if picker {
        controls.extend((0..TIMEOUTS.len()).map(Timeout));
    }
    let step = if backwards { controls.len() - 1 } else { 1 };
    let index = controls
        .iter()
        .position(|control| Some(*control) == current)
        .map_or(if backwards { controls.len() - 1 } else { 0 }, |index| {
            (index + step) % controls.len()
        });
    controls[index]
}

impl Review {
    // Escrow uses a single movable panel. Each transfer row owns a separate panel.
    pub fn copy_control(&self, index: usize) -> Control {
        Control::CopyAddress(if self.offer.is_some() { 0 } else { index })
    }
}

impl Item {
    pub fn visible_height(&self) -> i32 {
        self.reveal.map_or(self.rect.h, |progress| {
            ((f64::from(self.rect.h + 8) * progress).round() as i32 - 8).max(0)
        })
    }

    pub fn icon_color(&self) -> u32 {
        match self.icon {
            Some(Icon::Copied) => BUY,
            Some(Icon::Chevron(_) | Icon::Copy) if self.color == WHITE => ISSUER_CYAN,
            _ => self.color,
        }
    }
}

impl Card {
    pub fn initial_focus(&self) -> Control {
        match self {
            Self::Password { .. } => Control::Password,
            Self::Review(_) => Control::Cancel,
        }
    }

    pub fn background(&self) -> u32 {
        match self {
            Self::Password { .. } => PASSWORD_BG,
            Self::Review(_) => REVIEW_BG,
        }
    }

    pub fn scrim(&self) -> (u32, u8) {
        match self {
            Self::Password { .. } => (0x000000, 153),
            Self::Review(_) => (0x080e18, 189),
        }
    }
}

struct Items<'a> {
    items: Vec<Item>,
    copied: Option<Control>,
    expanded_panel: Option<(String, Font, Rect)>,
    measure: &'a dyn Fn(&str, Font, i32) -> (i32, i32),
}

impl Items<'_> {
    fn text(&mut self, title: &str, size: i32, bold: bool, color: u32, align: Align, rect: Rect) {
        self.items.push(Item {
            control: None,
            title: title.into(),
            font: Font::new(size, bold),
            color,
            fill: None,
            border: None,
            radius: 0,
            rect,
            align,
            caption: None,
            hint: None,
            icon: None,
            reveal: None,
        });
    }

    fn button(&mut self, control: Control, title: &str, rect: Rect) -> &mut Item {
        self.text(title, 14, true, WHITE, Align::Center, rect);
        let item = self.items.last_mut().unwrap();
        item.control = Some(control);
        item
    }

    fn label(&mut self, title: &str, font: Font, color: u32, x: i32, y: i32, w: i32) -> i32 {
        let height = (self.measure)(title, font, w).1;
        self.text(
            title,
            font.size,
            font.bold,
            color,
            Align::Left,
            Rect::new(x, y, w, height),
        );
        height
    }

    fn address_panel(
        &self,
        address: &str,
        x: i32,
        y: i32,
        inner: i32,
        transfer: bool,
    ) -> (String, Font, Rect) {
        let font = Font {
            size: 13,
            bold: transfer,
            mono: true,
        };
        let text_width = (inner - 56).max(1);
        let columns = (text_width / (self.measure)("AAAAA ", font, 0).0).clamp(1, 6) as usize;
        let columns = if transfer && columns == 5 { 4 } else { columns };
        let mut text = String::new();
        for group in 0..12 {
            if group > 0 {
                text.push(if group % columns == 0 { '\n' } else { ' ' });
            }
            text.push_str(&address[group * 5..group * 5 + 5]);
        }
        let h = (self.measure)(&text, font, text_width).1 + 18;
        (text, font, Rect::new(x, y, inner, h))
    }

    fn copy_panel(
        &mut self,
        (text, font, rect): (String, Font, Rect),
        control: Control,
        reveal: Option<f64>,
    ) {
        let copied = self.copied == Some(control);
        let panel = self.button(control, &text, rect);
        panel.hint = Some(if copied { "Copied" } else { "Copy address" }.into());
        panel.align = Align::Left;
        panel.font = font;
        panel.icon = Some(if copied { Icon::Copied } else { Icon::Copy });
        panel.color = if reveal.is_some() { WHITE } else { ISSUER_CYAN };
        panel.fill = Some(0x101418);
        panel.border = Some(0x465058);
        panel.radius = 6;
        panel.reveal = reveal;
    }

    fn offer_list(
        &mut self,
        offer: &Offer,
        expanded: Option<usize>,
        inset: i32,
        top: i32,
        mut y: i32,
        inner: i32,
    ) -> OfferList {
        let measure = self.measure;
        let mut list = OfferList {
            top,
            ..Default::default()
        };
        let mut index = usize::from(offer.recipient.is_some());
        for (i, side) in offer.sides.iter().enumerate() {
            let top = y;
            let left = inset + 13;
            let right = inset + inner - 13;
            let (arrow, color) = if i == 0 {
                ("↗", 0xff8989)
            } else {
                ("↙", ISSUER_CYAN)
            };
            self.text(
                arrow,
                18,
                true,
                color,
                Align::Left,
                Rect::new(left, y + 6, 22, 24),
            );
            self.text(
                side.title,
                15,
                true,
                WHITE,
                Align::Left,
                Rect::new(left + 22, y + 7, inner - 120, 22),
            );
            if !side.note.is_empty() {
                self.text(
                    side.note,
                    12,
                    false,
                    0xadb5bd,
                    Align::Right,
                    Rect::new(right - 70, y + 8, 70, 20),
                );
            }
            y += 33;
            let symbol_width = side
                .assets
                .iter()
                .map(|asset| measure(&asset.symbol, Font::new(14, false), 0).0 + 6)
                .max()
                .unwrap_or(0)
                .max(74);
            for asset in &side.assets {
                self.text(
                    &asset.symbol,
                    14,
                    false,
                    0xe1e7ec,
                    Align::Left,
                    Rect::new(left, y, symbol_width, 24),
                );
                let amount_w =
                    (measure(&asset.amount, Font::new(14, true), 0).0 + 4).min(right - left);
                let amount_x = right - amount_w;
                if amount_x < left + symbol_width {
                    y += 24;
                }
                self.text(
                    &asset.amount,
                    14,
                    true,
                    WHITE,
                    Align::Right,
                    Rect::new(amount_x, y, amount_w, 24),
                );
                y += 24;
                if !asset.issuer.is_empty() {
                    let address = &asset.issuer;
                    let font = Font {
                        size: 12,
                        bold: false,
                        mono: true,
                    };
                    let button_w = measure("AAAAA…AAAAA", font, 0).0 + 30;
                    let mut x = left + symbol_width;
                    if x + button_w + 4 > amount_x {
                        y += 24;
                        x = left;
                    }
                    let rect = Rect::new(x, y - 24, button_w, 24);
                    if address.len() == 60 {
                        let open = expanded == Some(index);
                        let short = format!("{}…{}", &address[..5], &address[55..]);
                        let button = self.button(Control::ToggleAddress(index), &short, rect);
                        button.color = 0x8ec7ce;
                        button.font = font;
                        button.icon = Some(Icon::Chevron(if open { 1.0 } else { 0.0 }));
                        button.hint = Some(format!("{} issuer, {address}", asset.symbol));
                        if open {
                            let panel =
                                self.address_panel(address, inset + 7, y + 8, inner - 14, true);
                            y = panel.2.bottom() + 4;
                            self.expanded_panel = Some(panel);
                        }
                        index += 1;
                    } else {
                        self.text(address, 12, false, 0xadb5bd, Align::Left, rect);
                    }
                }
            }
            list.sides[i] = Rect::new(inset, top, inner, y + 6 - top);
            y = list.sides[i].bottom() + 10;
        }
        list
    }

    fn line(&mut self, x: i32, y: i32, width: i32) {
        self.text("", 1, false, WHITE, Align::Left, Rect::new(x, y, width, 1));
        self.items.last_mut().unwrap().fill = Some(0x3a3e43);
    }
}

fn transfer_preview(address: &str, fits: impl Fn(&str) -> bool) -> String {
    let (mut min, mut max) = (2, address.len());
    let mut preview = String::from("…");
    while min <= max {
        let n = (min + max) / 2;
        let text = if n == address.len() {
            address.to_string()
        } else {
            format!(
                "{}…{}",
                &address[..n.div_ceil(2)],
                &address[address.len() - n / 2..]
            )
        };
        if fits(&text) {
            preview = text;
            min = n + 1;
        } else {
            max = n - 1;
        }
    }
    preview
}

pub fn arrange(
    card: &Card,
    width: i32,
    height: i32,
    choice: usize,
    picker_open: bool,
    copied: bool,
    measure: impl Fn(&str, Font, i32) -> (i32, i32),
) -> Layout {
    use Control::*;
    let mut out = Items {
        items: Vec::new(),
        expanded_panel: None,
        copied: if copied { card.copy_control() } else { None },
        measure: &measure,
    };
    let mut picker = None;
    let mut picker_anchor = 0;
    // Append optional details last so other controls keep their native slots.
    let mut listing_pill = None;
    let mut offer_list = None;
    let compact = width < 640;
    let (card_width, card_height) = match card {
        Card::Password { profile, .. } => {
            let w = 500.min(width - 48).max(1);
            let inset = 28.min(w / 5);
            let inner = w - 2 * inset;
            let title = out.label(
                "Unlock wallet",
                Font::new(24, true),
                WHITE,
                inset,
                28,
                inner,
            );
            let y = 28 + title.max(30) + 8;
            let context = out.label(profile, Font::new(15, true), 0xa6b9ce, inset, y, inner);
            let y = y + context.max(24) + 20;
            out.text(
                "Password",
                13,
                false,
                0xcbd1d5,
                Align::Left,
                Rect::new(inset, y, inner, 18),
            );
            let edit = out.button(Password, "", Rect::new(inset, y + 27, inner, 48));
            edit.font = Font::new(14, false);
            edit.fill = Some(0x111b24);
            edit.border = Some(0x364858);
            edit.radius = 10;
            let y = y + 95;
            let cancel = out.button(Cancel, "Cancel", Rect::new(inset - 4, y, 88.min(inner), 48));
            cancel.font = Font::new(15, false);
            cancel.color = 0x98a9b7;
            let mut confirm = if inner < 260 {
                Rect::new(inset, y + 56, inner, 48)
            } else {
                Rect::new(inset + 104, y, inner - 104, 48)
            };
            let clock_text = SHORT_TIMEOUTS[choice];
            let clock_width = (measure(clock_text, Font::new(15, false), 0).0 + 32)
                .max(68)
                .min(inner);
            let remaining = confirm.w - 22 - clock_width;
            let inline = inner >= 260 && remaining >= 138;
            let clock = Rect::new(
                inset + inner - clock_width,
                if inline {
                    confirm.y
                } else {
                    confirm.bottom() + 6
                },
                clock_width,
                if inline { 48 } else { 42 },
            );
            if inline {
                confirm.w = remaining;
            }
            let button = out.button(Confirm, "Continue", confirm);
            button.fill = Some(ACCENT);
            button.color = 0x062b36;
            button.radius = 10;
            button.align = Align::Left;
            button.icon = Some(Icon::Arrow);
            let button = out.button(Clock, clock_text, clock);
            button.font = Font::new(15, false);
            button.color = 0xadb5bd;
            button.icon = Some(Icon::Clock);
            let card_height = clock.bottom() + 28;
            if picker_open {
                let pw = (w - 16).clamp(1, 408);
                let px = (w - pw - 8).max(0);
                let py = clock.bottom() + 8;
                picker_anchor =
                    (clock.x + clock.w / 2 - px).clamp(12.min(pw / 2), (pw - 12).max(pw / 2));
                let pad = 16.min(pw / 5);
                let heading = out.label(
                    "Lock the wallet after",
                    Font::new(16, true),
                    WHITE,
                    px + pad,
                    py + 25,
                    pw - pad * 2,
                );
                let columns = if pw >= 380 {
                    6
                } else if pw >= 260 {
                    3
                } else if pw >= 180 {
                    2
                } else {
                    1
                };
                let option_y = py + 25 + heading + 5;
                let option_pad = if columns == 6 { 12 } else { pad };
                let option_width = if columns == 6 {
                    (pw - 24 - 80 - 64) / 4
                } else {
                    (pw - option_pad * 2) / columns
                };
                for (index, short) in SHORT_TIMEOUTS.iter().enumerate() {
                    let text = if index == 0 {
                        "Each\ntransaction".to_string()
                    } else {
                        format!("{short}\n ")
                    };
                    let (option_x, button_width) = match (columns, index) {
                        (6, 0) => (0, 80),
                        (6, 5) => (80 + 4 * option_width, 64),
                        (6, index) => (80 + (index as i32 - 1) * option_width, option_width),
                        (_, index) => ((index as i32 % columns) * option_width, option_width),
                    };
                    let button = out.button(
                        Timeout(index),
                        &text,
                        Rect::new(
                            px + option_pad + option_x,
                            option_y + (index as i32 / columns) * 63,
                            button_width,
                            60,
                        ),
                    );
                    let selected = index == choice;
                    button.font = Font::new(13, selected);
                    button.color = if selected { 0x36d8eb } else { 0xc2ced9 };
                    button.icon = Some(match index {
                        0 => Icon::Locked,
                        5 => Icon::NoLock,
                        _ => Icon::Clock,
                    });
                }
                let note_y = option_y + (5 / columns + 1) * 63 + 5;
                let note_height = out.label(
                    HELP,
                    Font::new(13, false),
                    0x9aa4ae,
                    px + pad,
                    note_y,
                    pw - pad * 2,
                );
                picker = Some(Rect::new(px, py, pw, note_y + note_height + 12 - py));
            }
            (w, card_height)
        }
        Card::Review(review) => {
            let w = 448.min(width - 24).max(1);
            let inset = (if compact { 20 } else { 24 }).min(w / 5);
            let inner = w - 2 * inset;
            let title_width = (inner - 38).max(1);
            let font = Font::new(if width < 360 { 22 } else { 24 }, true);
            let title_height = measure(&review.title, font, title_width).1;
            let header = title_height.max(28);
            out.text(
                &review.title,
                font.size,
                font.bold,
                WHITE,
                Align::Left,
                Rect::new(
                    inset,
                    24 + (header - title_height) / 2,
                    title_width,
                    title_height,
                ),
            );
            let close = out.button(
                Close,
                "",
                Rect::new(w - inset - 26, 24 + (header - 26) / 2, 26, 26),
            );
            close.color = 0xaaf7fb;
            close.fill = Some(0x252b30);
            close.border = Some(0x407379);
            close.radius = 13;
            close.icon = Some(Icon::Close);
            let y = 24 + header + 16;
            out.line(inset, y, inner);
            let mut y = y + 21;
            if !review.headline.is_empty() {
                let font = Font::new(14, true);
                let badge_width = review.side.map_or(0, |side| {
                    measure(side.label(), Font::new(12, true), 0).0 + 24
                });
                let headline_width = (inner
                    - if badge_width == 0 {
                        0
                    } else {
                        badge_width + 12
                    })
                .max(1);
                // Keep the native label's hit area clear of the issuer button.
                let label_width = if review.issuer.is_some() || review.ipo_badge.is_some() {
                    (measure(&review.headline, font, 0).0 + 2).min(headline_width)
                } else {
                    headline_width
                };
                let headline_height = measure(&review.headline, font, label_width).1;
                let row_height =
                    headline_height.max(if badge_width > 0 || review.ipo_badge.is_some() {
                        24
                    } else {
                        0
                    });
                out.text(
                    &review.headline,
                    14,
                    true,
                    WHITE,
                    Align::Left,
                    Rect::new(
                        inset,
                        y + (row_height - headline_height) / 2,
                        label_width,
                        headline_height,
                    ),
                );
                if let Some(side) = review.side {
                    let (color, fill) = if side == Side::Buy {
                        (BUY, 0x223d30)
                    } else {
                        (SELL, 0x4b3237)
                    };
                    out.text(
                        side.label(),
                        12,
                        true,
                        color,
                        Align::Center,
                        Rect::new(
                            w - inset - badge_width,
                            y + (row_height - 24) / 2,
                            badge_width,
                            24,
                        ),
                    );
                    let badge = out.items.last_mut().unwrap();
                    badge.fill = Some(fill);
                    badge.radius = 12;
                }
                let top = y;
                y += row_height;
                if let Some(text) = &review.ipo_badge {
                    let width = (measure(text, Font::new(13, true), 0).0 + 16).min(inner);
                    let offset = label_width + 8;
                    let rect = if offset + width <= inner {
                        Rect::new(inset + offset, top + (row_height - 24) / 2, width, 24)
                    } else {
                        y += 28;
                        Rect::new(inset, y - 24, width, 24)
                    };
                    out.text(text, 13, true, ISSUER_CYAN, Align::Center, rect);
                    let badge = out.items.last_mut().unwrap();
                    badge.fill = Some(0x2e353d);
                    badge.radius = 6;
                }
                if let Some(issuer) = &review.issuer {
                    let issuer_font = Font::new(10, false);
                    let width = (measure(&issuer.label, issuer_font, 0).0 + 12 + 4 + 11).min(inner);
                    let offset = label_width + 6;
                    let rect = if offset + width <= headline_width {
                        Rect::new(inset + offset, top + (row_height - 19) / 2, width, 19)
                    } else {
                        y += 4 + 19;
                        Rect::new(inset, y - 19, width, 19)
                    };
                    let link = out.button(Control::Issuer, &issuer.label, rect);
                    link.hint = Some(issuer.hint.clone());
                    link.font = issuer_font;
                    link.icon = Some(Icon::ExternalLink);
                    link.color = 0x66f6ff;
                    link.fill = Some(0x393e45);
                    link.radius = 4;
                    let pill = match review.listing.get() {
                        Some(Listing::Delisted) => Some("DELISTED"),
                        Some(Listing::Unknown) => Some("STATUS UNKNOWN"),
                        Some(Listing::Listed) | None => None,
                    };
                    if let Some(text) = pill {
                        let width = (measure(text, Font::new(10, true), 0).0 + 14).min(inner);
                        listing_pill = Some((text, Rect::new(inset, y + 4, width, 18)));
                        y += 4 + 18;
                    }
                }
                y += 20;
            }
            let progress = review.address_progress();
            let mut address_index = 0;
            let mut layout_address =
                |out: &mut Items<'_>, mut y: i32, label: &str, address: &str| {
                    let index = address_index;
                    address_index += 1;
                    let expanded = review.expanded.get() == Some(index);
                    let transfer = Review::is_transfer_address(label, address);
                    let full_width = transfer || review.offer.is_some();
                    let font = Font {
                        size: 14,
                        bold: true,
                        mono: !full_width,
                    };
                    let short = if full_width {
                        let label_column = if review.offer.is_some() {
                            measure(label, Font::new(14, false), 0).0 + 12
                        } else if compact {
                            56
                        } else {
                            68
                        };
                        let available = inner - label_column - 30;
                        transfer_preview(address, |s| measure(s, font, 0).0 <= available)
                    } else {
                        format!("{}…{}", &address[..5], &address[55..])
                    };
                    let width = measure(&short, font, 0).0 + 30;
                    let label_w = (inner - width - 8).max(1);
                    let label_h = measure(label, Font::new(14, false), label_w).1;
                    let height = label_h.max(22);
                    out.text(
                        label,
                        14,
                        false,
                        0xadb5bd,
                        Align::Left,
                        Rect::new(inset, y + (height - label_h) / 2, label_w, label_h),
                    );
                    let button = out.button(
                        ToggleAddress(index),
                        &short,
                        Rect::new(w - inset - width, y, width, height),
                    );
                    button.color = if full_width { WHITE } else { ISSUER_CYAN };
                    button.font = font;
                    button.icon = Some(Icon::Chevron(progress[index]));
                    button.hint = Some(format!("{label}, {address}"));
                    y += height;
                    if transfer {
                        let panel = out.address_panel(address, inset, y + 8, inner, true);
                        y += (f64::from(panel.2.h + 8) * progress[index]).round() as i32;
                        out.copy_panel(panel, CopyAddress(index), Some(progress[index]));
                    } else if expanded {
                        let panel = out.address_panel(address, inset, y + 8, inner, full_width);
                        y = panel.2.bottom();
                        out.expanded_panel = Some(panel);
                    }
                    y
                };
            if let Some(offer) = &review.offer {
                let top = y;
                if let Some(recipient) = &offer.recipient {
                    y = layout_address(&mut out, y, "Private to", recipient) + 16;
                }
                let list = out.offer_list(offer, review.expanded.get(), inset, top, y, inner);
                y = list.sides[1].bottom();
                if !review.rows.is_empty() {
                    y += 14;
                }
                offer_list = Some(list);
            }
            let token_first = review.rows.first().is_some_and(|row| row.0 == "Token");
            for (index, (label, value)) in review.rows.iter().enumerate() {
                if index != 0 {
                    y += 16;
                }
                if index == usize::from(token_first) {
                    if let Some(issuer) = &review.swap_issuer {
                        y = layout_address(&mut out, y, &issuer.label, &issuer.address) + 16;
                    }
                }
                if Review::is_transfer_address(label, value) {
                    y = layout_address(&mut out, y, label, value);
                    continue;
                }
                if review.divider == Some(index) {
                    out.line(inset, y, inner);
                    y += 17;
                }
                if label.is_empty() {
                    y += out.label(value, Font::new(12, false), 0xfde68a, inset, y, inner);
                    continue;
                }
                let strong = review.emphasis(index);
                let label_font = Font::new(14, strong);
                let value_font = Font::new(14, true);
                let label_width = measure(label, label_font, 0)
                    .0
                    .max(52)
                    .min(inner / 2)
                    .max(1);
                let identity = value.len() == 60 && value.bytes().all(|b| b.is_ascii_uppercase());
                let mut value_width =
                    (inner - label_width - if compact && identity { 4 } else { 16 }).max(1);
                if identity && measure(value, value_font, 0).0 > value_width {
                    let half = measure(&value[..30], value_font, 0)
                        .0
                        .max(measure(&value[30..], value_font, 0).0);
                    value_width = value_width.min(half + 3);
                }
                let label_h = measure(label, label_font, label_width).1;
                let value_h = measure(value, value_font, value_width).1;
                let row_h = (if identity { 34 } else { 20 }).max(label_h).max(value_h);
                let (label_color, value_color) = match label.as_str() {
                    "Price impact high" => (SELL, SELL),
                    "Price impact" => (0xadb5bd, review.impact_color.unwrap_or(WHITE)),
                    _ if label.starts_with("Estimated ") && label.ends_with(" out") => {
                        (0xadb5bd, ISSUER_CYAN)
                    }
                    _ if strong => (WHITE, WHITE),
                    _ => (0xadb5bd, WHITE),
                };
                out.text(
                    label,
                    14,
                    strong,
                    label_color,
                    Align::Left,
                    Rect::new(inset, y + (row_h - label_h) / 2, label_width, label_h),
                );
                out.text(
                    value,
                    14,
                    true,
                    value_color,
                    Align::Right,
                    Rect::new(
                        w - inset - value_width,
                        y + (row_h - value_h) / 2,
                        value_width,
                        value_h,
                    ),
                );
                y += row_h;
            }
            y += 24;
            if review.footer_divider {
                out.line(inset, y, inner);
                y += 17;
            }
            let caption = review.fee.as_ref().map(|value| format!("+ {value} fee"));
            let gap = if compact { 8 } else { 12 };
            let padding = if compact { 16 } else { 34 };
            let button_font = Font::new(14, true);
            let mut cancel_width = measure(review.cancel, button_font, 0).0 + padding;
            let caption_width = caption
                .as_ref()
                .map_or(0, |value| measure(value, Font::new(11, false), 0).0);
            let mut confirm_width = measure(&review.confirm, button_font, 0)
                .0
                .max(caption_width)
                + padding;
            let button_height = if caption.is_some() {
                if compact {
                    50
                } else {
                    53
                }
            } else {
                46
            };
            let extra = inner - cancel_width - confirm_width - gap;
            let (cancel_box, confirm_box) = if extra < 0 {
                let h = measure(&review.confirm, button_font, inner).1
                    + caption
                        .as_ref()
                        .map_or(0, |text| measure(text, Font::new(11, false), inner).1);
                (
                    Rect::new(inset, y, inner, button_height),
                    Rect::new(
                        inset,
                        y + button_height + gap,
                        inner,
                        button_height.max(h + 16),
                    ),
                )
            } else {
                if compact {
                    confirm_width += extra * 3 / 5;
                    cancel_width = inner - confirm_width - gap;
                }
                (
                    Rect::new(
                        w - inset - confirm_width - gap - cancel_width,
                        y,
                        cancel_width,
                        button_height,
                    ),
                    Rect::new(w - inset - confirm_width, y, confirm_width, button_height),
                )
            };
            let cancel = out.button(Cancel, review.cancel, cancel_box);
            cancel.border = Some(0x4c5155);
            cancel.radius = cancel_box.h / 2;
            let ready = card.ready();
            let confirm = out.button(Confirm, &review.confirm, confirm_box);
            let fill = if review.side == Some(Side::Buy) {
                BUY
            } else {
                SELL
            };
            confirm.fill = Some(if ready { fill } else { disabled(fill) });
            if !ready {
                confirm.color = disabled(WHITE);
            }
            confirm.radius = confirm_box.h / 2;
            confirm.caption = caption;
            (w, confirm_box.bottom() + 24)
        }
    };
    if let Some(panel) = out.expanded_panel.take() {
        out.copy_panel(panel, CopyAddress(0), offer_list.map(|_| 1.0));
    }
    if let Some((text, rect)) = listing_pill {
        out.text(text, 10, true, 0xff7b8a, Align::Center, rect);
        let pill = out.items.last_mut().unwrap();
        pill.fill = Some(0x3a262d);
        pill.border = Some(0x652833);
        pill.radius = 9;
    }
    let available = (height - 48).max(1);
    let content_height = picker.map_or(card_height, |panel| panel.bottom().max(card_height));
    // Use the space above the card before scrolling its heading out of view.
    let visible = content_height.min(available);
    let centered = (height - card_height.min(available)) / 2;
    let top = centered.min((height - visible - 24).max(0));
    if let Some(list) = &mut offer_list {
        let room = list.height() - (content_height - visible);
        // A very small window still needs to reach the actions by scrolling the entire card.
        list.visible = if room >= 88 { room } else { list.height() };
    }
    Layout {
        offer: offer_list,
        viewport: Rect::new((width - card_width) / 2, top, card_width, visible),
        card: Rect::new(0, 0, card_width, card_height),
        picker,
        picker_anchor,
        content_height,
        items: out.items,
    }
}
