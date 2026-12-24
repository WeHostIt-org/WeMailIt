//! A message's colours on the dark mail frame.
//!
//! [`darken`] takes the HTML the sanitiser made ([`crate::OwnerHandle::render_html`])
//! and changes colours only: light backgrounds become dark ones of the same hue,
//! and text that would be hard to read on them becomes lighter. It never decides
//! what is safe: it reads only the sanitiser's own output, copies everything but
//! colours unchanged, and writes nothing of the sender's in their place, only
//! `#rrggbb` values it computed. Anything it does not recognise makes it give up
//! (`None`), and the message is then shown on the light page as before.
//!
//! - **Backgrounds** (`background-color`, `bgcolor`): a dark one stays; any other
//!   is turned over (white becomes the page's colour) and kept dark enough for
//!   the page's text ([`MAX_BACKGROUND`]).
//! - **Text** (`color`, and colours inherited or of links): kept when it already
//!   has a contrast of [`MIN_CONTRAST`] with the background it is on, otherwise
//!   made lighter until it has.
//! - **Text the sender hid** by giving it (nearly) the colour of its background
//!   stays hidden, as on the light page.
//! - **Lines** (borders): turned over like backgrounds, so faint ones stay faint.
//! - **Pictures** are not changed.

use std::borrow::Cow;

/// The dark page's background, the app's dark panel (`--color-surface`).
/// The same values are in [`crate::frame_document::FRAME_STYLE`] (a test checks).
pub(crate) const PAGE: Rgb = Rgb(0x17, 0x1b, 0x1f);
/// The dark page's text (`--color-text`).
pub(crate) const TEXT: Rgb = Rgb(0xf3, 0xf5, 0xf7);
/// The dark page's links (`--color-accent-text`).
pub(crate) const LINK: Rgb = Rgb(0x00, 0xcb, 0xea);
/// The light page's background, text and links.
pub(crate) const LIGHT_PAGE: Rgb = Rgb(0xff, 0xff, 0xff);
pub(crate) const LIGHT_TEXT: Rgb = Rgb(0x1d, 0x21, 0x25);
pub(crate) const LIGHT_LINK: Rgb = Rgb(0x0a, 0x6c, 0x94);

/// The least contrast of text with its background (WCAG AA).
const MIN_CONTRAST: f64 = 4.5;
/// Below this contrast on the light page, text counts as hidden by its sender.
const HIDDEN_CONTRAST: f64 = 1.15;
/// The largest relative luminance of a background: [`TEXT`] has a contrast of
/// at least [`MIN_CONTRAST`] with it.
const MAX_BACKGROUND: f64 = 0.16;

/// Elements without an end tag in the sanitiser's output.
const VOID: &[&str] = &["br", "col", "hr", "img", "wbr"];

/// An opaque colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub(crate) fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// The relative luminance (WCAG).
    fn luminance(self) -> f64 {
        let channel = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(self.0) + 0.7152 * channel(self.1) + 0.0722 * channel(self.2)
    }

    /// The contrast ratio of two colours (WCAG), 1 to 21.
    pub(crate) fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Hue (0 to 360), saturation and lightness (0 to 1).
    fn hsl(self) -> (f64, f64, f64) {
        let (red, green, blue) = (
            f64::from(self.0) / 255.0,
            f64::from(self.1) / 255.0,
            f64::from(self.2) / 255.0,
        );
        let (max, min) = (red.max(green).max(blue), red.min(green).min(blue));
        let (lightness, spread) = (f64::midpoint(max, min), max - min);
        if spread < 1e-9 {
            return (0.0, 0.0, lightness);
        }
        let saturation = spread / (1.0 - (2.0 * lightness - 1.0).abs());
        let sextant = if self.0 >= self.1 && self.0 >= self.2 {
            ((green - blue) / spread).rem_euclid(6.0)
        } else if self.1 >= self.2 {
            (blue - red) / spread + 2.0
        } else {
            (red - green) / spread + 4.0
        };
        (sextant * 60.0, saturation, lightness)
    }

    fn from_hsl(hue: f64, saturation: f64, lightness: f64) -> Self {
        let (saturation, lightness) = (saturation.clamp(0.0, 1.0), lightness.clamp(0.0, 1.0));
        let reach = saturation * lightness.min(1.0 - lightness);
        let channel = |offset: f64| {
            let step = (offset + hue / 30.0).rem_euclid(12.0);
            byte((lightness - reach * (step - 3.0).min(9.0 - step).clamp(-1.0, 1.0)) * 255.0)
        };
        Self(channel(0.0), channel(8.0), channel(4.0))
    }
}

/// `value` as a colour channel.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped
fn byte(value: f64) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// A colour as written: opaque or not.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Colour {
    rgb: Rgb,
    alpha: f64,
}

impl Colour {
    fn opaque(rgb: Rgb) -> Self {
        Self { rgb, alpha: 1.0 }
    }

    /// The colour seen when it is painted over `under`.
    fn over(self, under: Rgb) -> Rgb {
        let mix =
            |c: u8, u: u8| byte(f64::from(c) * self.alpha + f64::from(u) * (1.0 - self.alpha));
        Rgb(
            mix(self.rgb.0, under.0),
            mix(self.rgb.1, under.1),
            mix(self.rgb.2, under.2),
        )
    }
}

/// `colour` with its lightness turned over: white becomes [`PAGE`], black
/// nearly white. Greys take the page's slight blue; pale tints lose the strong
/// saturation they would show when dark.
fn turned(colour: Rgb) -> Rgb {
    let (h, s, l) = colour.hsl();
    let (page_h, page_s, page_l) = PAGE.hsl();
    let (h, s) = if s < 0.05 || l > 0.995 {
        (page_h, page_s)
    } else if l > 0.8 {
        (h, s.min(0.5))
    } else {
        (h, s)
    };
    Rgb::from_hsl(h, s, page_l + (1.0 - l) * 0.8)
}

/// The dark page's background for the light page's `colour`.
fn background(colour: Rgb) -> Rgb {
    if colour.luminance() <= MAX_BACKGROUND {
        return colour;
    }
    let mut dark = turned(colour);
    while dark.luminance() > MAX_BACKGROUND {
        let (h, s, l) = dark.hsl();
        dark = Rgb::from_hsl(h, s, l - 0.02);
    }
    dark
}

/// The dark page's text colour: `light` is the text and its background on the
/// light page, `on` the background it has here.
fn text(light: Rgb, light_on: Rgb, on: Rgb) -> Rgb {
    if light.contrast(light_on) < HIDDEN_CONTRAST {
        return on;
    }
    let start = match light {
        LIGHT_TEXT => TEXT,
        LIGHT_LINK => LINK,
        other => other,
    };
    if start.contrast(on) >= MIN_CONTRAST {
        return start;
    }
    let (h, s, l) = start.hsl();
    let mut l = l.max(0.95 - l);
    while l < 1.0 {
        let lighter = Rgb::from_hsl(h, s, l);
        if lighter.contrast(on) >= MIN_CONTRAST {
            return lighter;
        }
        l += 0.02;
    }
    Rgb(0xff, 0xff, 0xff)
}

/// What an element paints on, and its text: on the light page and here.
#[derive(Clone, Copy)]
struct Paint {
    light_on: Rgb,
    light_text: Rgb,
    on: Rgb,
    text: Rgb,
}

/// The sanitised `html` with its colours made for the dark page, or `None`
/// when it is not written the way the sanitiser writes.
pub(crate) fn darken(html: &str) -> Option<String> {
    let mut out = String::with_capacity(html.len() + html.len() / 8);
    let mut open: Vec<(&str, Paint)> = Vec::new();
    let page = Paint {
        light_on: LIGHT_PAGE,
        light_text: LIGHT_TEXT,
        on: PAGE,
        text: TEXT,
    };
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(end) = rest.strip_prefix("</") {
            let (name, after) = end.split_once('>')?;
            if open.pop()?.0 != name {
                return None;
            }
            out.push_str(&rest[..name.len() + 3]);
            rest = after;
            continue;
        }
        let tag = Tag::read(rest)?;
        rest = &rest[tag.source.len()..];
        let around = open.last().map_or(page, |(_, p)| *p);
        let paint = tag.write(around, &mut out);
        if !VOID.contains(&tag.name) {
            open.push((tag.name, paint));
        }
    }
    out.push_str(rest);
    open.is_empty().then_some(out)
}

/// A start tag as the sanitiser writes it: `<name a="…" b="…">`.
struct Tag<'a> {
    source: &'a str,
    name: &'a str,
    attributes: Vec<(&'a str, &'a str)>,
}

impl<'a> Tag<'a> {
    fn read(source: &'a str) -> Option<Self> {
        let is_name = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        };
        let inner = source.strip_prefix('<')?;
        let name = &inner[..inner.find([' ', '>'])?];
        let mut rest = &inner[name.len()..];
        let mut attributes = Vec::new();
        while let Some(attribute) = rest.strip_prefix(' ') {
            let (key, value) = attribute.split_once("=\"")?;
            let (value, after) = value.split_once('"')?;
            if !is_name(key) {
                return None;
            }
            attributes.push((key, value));
            rest = after;
        }
        let after = rest.strip_prefix('>')?;
        is_name(name).then_some(Self {
            source: &source[..source.len() - after.len()],
            name,
            attributes,
        })
    }

    fn attribute(&self, key: &str) -> Option<&'a str> {
        self.attributes
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
    }

    /// Writes the tag with its colours for the dark page, inside `around`.
    fn write(&self, around: Paint, out: &mut String) -> Paint {
        let style = self.attribute("style").unwrap_or_default();
        let declarations = || {
            style
                .split(';')
                .filter_map(|d| d.split_once(':'))
                .map(|(name, value)| (name, value.trim()))
        };
        let mut own_background = self.attribute("bgcolor").and_then(attribute_colour);
        let mut own_text = self
            .attribute("color")
            .and_then(attribute_colour)
            .map(|c| c.over(around.light_on));
        if self.name == "a" && self.attribute("href").is_some() {
            own_text = Some(LIGHT_LINK);
        }
        let mut said_text = None;
        for (name, value) in declarations() {
            match name {
                "background-color" => match css_colour(value) {
                    Some(c) => own_background = Some(c),
                    // `transparent`, or a word such as a system colour.
                    None if is_word(value) => own_background = None,
                    None => {}
                },
                "color" => match css_colour(value) {
                    Some(c) => said_text = Some(Said::Colour(c)),
                    None if matches!(value, "inherit" | "unset" | "currentcolor") => {
                        said_text = Some(Said::Inherited);
                    }
                    None if is_word(value) => said_text = Some(Said::Default),
                    None => {}
                },
                _ => {}
            }
        }
        let own_background = own_background.filter(|c| c.alpha > 0.0);

        let mut paint = around;
        if let Some(colour) = own_background {
            paint.light_on = colour.over(around.light_on);
            // A see-through tint of what is already there stays what is there.
            paint.on = if paint.light_on == around.light_on {
                around.on
            } else {
                background(paint.light_on)
            };
        }
        match said_text {
            Some(Said::Colour(c)) => own_text = Some(c.over(paint.light_on)),
            Some(Said::Inherited) => own_text = Some(around.light_text),
            Some(Said::Default) => own_text = Some(LIGHT_TEXT),
            None => {}
        }
        paint.light_text = own_text.unwrap_or(around.light_text);
        paint.text = text(paint.light_text, paint.light_on, paint.on);

        // What the page's own style sheet or the element around would give.
        let given = if self.name == "a" && self.attribute("href").is_some() {
            LINK
        } else {
            around.text
        };
        let write_text =
            paint.text != given || said_text.is_some() || self.attribute("color").is_some();
        let mut new_style: Vec<Cow<'_, str>> = Vec::new();
        for (name, value) in declarations() {
            match name {
                "color" | "background-color" => {}
                "text-decoration" | "text-decoration-color" => new_style.push(
                    recoloured(name, value, |c| {
                        text(c.over(paint.light_on), paint.light_on, paint.on)
                    })
                    .into(),
                ),
                _ if name.starts_with("border") => new_style
                    .push(recoloured(name, value, |c| turned(c.over(paint.light_on))).into()),
                _ => new_style.push(format!("{name}:{value}").into()),
            }
        }
        if own_background.is_some() {
            new_style.push(format!("background-color:{}", paint.on.hex()).into());
        }
        if write_text {
            new_style.push(format!("color:{}", paint.text.hex()).into());
        }

        out.push('<');
        out.push_str(self.name);
        for (key, value) in &self.attributes {
            if matches!(*key, "style" | "bgcolor" | "color") {
                continue;
            }
            for part in [" ", key, "=\"", value, "\""] {
                out.push_str(part);
            }
        }
        if !new_style.is_empty() {
            out.push_str(" style=\"");
            out.push_str(&new_style.join(";"));
            out.push('"');
        }
        out.push('>');
        paint
    }
}

/// What a `color` declaration says.
#[derive(Clone, Copy)]
enum Said {
    Colour(Colour),
    /// The colour of the element around.
    Inherited,
    /// `initial`, or a word that is not a colour's name: the page's text.
    Default,
}

fn is_word(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
}

/// A declaration with each colour in its value replaced by `change`'s.
fn recoloured(name: &str, value: &str, change: impl Fn(Colour) -> Rgb) -> String {
    let mut out = format!("{name}:");
    let mut rest = value;
    while !rest.is_empty() {
        // Up to the next space outside brackets.
        let mut depth = 0_u32;
        let end = rest
            .find(|c| {
                match c {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                c == ' ' && depth == 0
            })
            .unwrap_or(rest.len());
        let (part, after) = rest.split_at(end);
        match css_colour(part) {
            // A see-through line stays unseen.
            Some(c) if c.alpha > 0.0 => out.push_str(&change(c).hex()),
            _ => out.push_str(part),
        }
        let spaces = after.len() - after.trim_start_matches(' ').len();
        out.push_str(&after[..spaces]);
        rest = &after[spaces..];
    }
    out
}

fn named(word: &str) -> Option<Colour> {
    cssparser::color::parse_named_color(word)
        .ok()
        .map(|(r, g, b)| Colour::opaque(Rgb(r, g, b)))
}

/// A CSS colour as the sanitiser writes it: a name, `#hex`, or `rgb()`,
/// `rgba()`, `hsl()` or `hsla()`. `None` for anything else (`transparent` and
/// `currentcolor` too).
fn css_colour(value: &str) -> Option<Colour> {
    if let Some(hex) = value.strip_prefix('#') {
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
            .collect::<Option<_>>()?;
        let pairs: Vec<u8> = match digits.len() {
            3 | 4 => digits.iter().map(|d| d * 17).collect(),
            6 | 8 => digits.chunks(2).map(|p| p[0] * 16 + p[1]).collect(),
            _ => return None,
        };
        return Some(Colour {
            rgb: Rgb(pairs[0], pairs[1], pairs[2]),
            alpha: pairs.get(3).map_or(1.0, |a| f64::from(*a) / 255.0),
        });
    }
    let Some((function, arguments)) = value.split_once('(') else {
        return named(value);
    };
    let arguments: Vec<&str> = arguments
        .strip_suffix(')')?
        .split([' ', ',', '/'])
        .filter(|a| !a.is_empty())
        .collect();
    if !matches!(arguments.len(), 3 | 4) {
        return None;
    }
    // A number, or a percentage of `whole`.
    let number = |at: usize, whole: f64| -> Option<f64> {
        let a = arguments[at];
        match a.strip_suffix('%') {
            Some(p) => p.parse::<f64>().ok().map(|p| p / 100.0 * whole),
            None => a.parse().ok(),
        }
    };
    let alpha = match arguments.len() {
        4 => number(3, 1.0)?.clamp(0.0, 1.0),
        _ => 1.0,
    };
    let rgb = match function {
        "rgb" | "rgba" => Rgb(
            byte(number(0, 255.0)?),
            byte(number(1, 255.0)?),
            byte(number(2, 255.0)?),
        ),
        "hsl" | "hsla" => {
            let hue = arguments[0].trim_end_matches("deg").parse::<f64>().ok()?;
            let part = |at: usize| {
                arguments[at]
                    .trim_end_matches('%')
                    .parse::<f64>()
                    .ok()
                    .map(|p| p / 100.0)
            };
            Rgb::from_hsl(hue, part(1)?, part(2)?)
        }
        _ => return None,
    };
    Some(Colour { rgb, alpha })
}

/// The colour of a `bgcolor` or `color` attribute by HTML's own rules ("parse
/// a legacy colour value"): any letters are a colour (`ffffff` without `#`).
fn attribute_colour(value: &str) -> Option<Colour> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if let Some(colour) = named(value) {
        return Some(colour);
    }
    if value.len() == 4 && value.starts_with('#') {
        return css_colour(value);
    }
    let mut digits: Vec<u8> = value
        .strip_prefix('#')
        .unwrap_or(value)
        .chars()
        .map(|c| {
            c.to_digit(16)
                .and_then(|d| u8::try_from(d).ok())
                .unwrap_or(0)
        })
        .collect();
    while digits.is_empty() || !digits.len().is_multiple_of(3) {
        digits.push(0);
    }
    let size = digits.len() / 3;
    let mut parts: Vec<&[u8]> = digits.chunks(size).collect();
    if size > 8 {
        for p in &mut parts {
            *p = &p[size - 8..];
        }
    }
    while parts[0].len() > 2 && parts.iter().all(|p| p[0] == 0) {
        for p in &mut parts {
            *p = &p[1..];
        }
    }
    let channel = |p: &[u8]| match p {
        [one] => *one,
        [high, low, ..] => high * 16 + low,
        [] => 0,
    };
    Some(Colour::opaque(Rgb(
        channel(parts[0]),
        channel(parts[1]),
        channel(parts[2]),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark(html: &str) -> String {
        darken(html).unwrap_or_else(|| panic!("not recognised: {html}"))
    }

    /// The last value of `property` in the first `style` of `html`.
    fn colour_of(html: &str, property: &str) -> Rgb {
        let style = html.split("style=\"").nth(1).unwrap();
        let style = style.split('"').next().unwrap();
        style
            .split(';')
            .filter_map(|d| d.split_once(':'))
            .rfind(|(n, _)| *n == property)
            .and_then(|(_, v)| css_colour(v))
            .unwrap_or_else(|| panic!("no {property} in {html}"))
            .rgb
    }

    #[test]
    fn mail_without_colours_is_unchanged() {
        for html in [
            "",
            "Just text &amp; more",
            "<h1>Thanks</h1><p style=\"text-align:center\">Hi<br>you</p>",
            "<a href=\"https://example.com/?a=1&amp;b=2\" target=\"_blank\">Go</a>",
            "<img alt=\"A > B\" src=\"data:image/png;base64,AAAA\">",
            "<ol reversed=\"\"><li>One</li></ol>",
        ] {
            assert_eq!(dark(html), html);
        }
    }

    #[test]
    fn a_white_background_becomes_the_page_and_its_text_light() {
        let out = dark("<div style=\"background-color:#ffffff;color:#000000\">Hi</div>");
        assert_eq!(colour_of(&out, "background-color"), PAGE);
        assert!(colour_of(&out, "color").contrast(PAGE) > 10.0, "{out}");
        for white in ["white", "#fff", "rgb(255,255,255)", "hsl(0,0%,100%)"] {
            let out = dark(&format!("<p style=\"background-color:{white}\">x</p>"));
            assert_eq!(colour_of(&out, "background-color"), PAGE, "{white}");
        }
        for white in ["ffffff", "#FFFFFF", "White", "#fff"] {
            let out = dark(&format!("<table bgcolor=\"{white}\"></table>"));
            assert_eq!(colour_of(&out, "background-color"), PAGE, "{white}");
            assert!(!out.contains("bgcolor"), "{out}");
        }
    }

    #[test]
    fn a_dark_design_keeps_its_colours() {
        let html = "<div style=\"background-color:#101820;color:#ffffff\">Hi</div>";
        assert_eq!(dark(html), html);
    }

    /// Every pair of a coarse grid of colours, in every way they can meet.
    #[test]
    fn text_is_readable_on_every_background() {
        let steps = [0_u8, 0x33, 0x66, 0x99, 0xcc, 0xff];
        let mut grid = Vec::new();
        for r in steps {
            for g in steps {
                grid.extend(steps.map(|b| Rgb(r, g, b)));
            }
        }
        for on in &grid {
            let there = background(*on);
            assert!(there.luminance() <= MAX_BACKGROUND, "{on:?} {there:?}");
            assert!(TEXT.contrast(there) >= MIN_CONTRAST, "{on:?} {there:?}");
            for ink in grid.iter().chain([&LIGHT_TEXT, &LIGHT_LINK]) {
                let shown = text(*ink, *on, there);
                if ink.contrast(*on) < HIDDEN_CONTRAST {
                    assert_eq!(shown, there, "hidden {ink:?} on {on:?}");
                } else {
                    assert!(
                        shown.contrast(there) >= MIN_CONTRAST,
                        "{ink:?} on {on:?}: {shown:?} on {there:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn inherited_text_and_links_follow_the_background_they_are_on() {
        // Red text around a red box: the box's text inherits it.
        let out =
            dark("<div style=\"color:#cc0000\">a<p style=\"background-color:#ffcccc\">b</p></div>");
        let inner = &out[out.find("<p").unwrap()..];
        let (on, ink) = (
            colour_of(inner, "background-color"),
            colour_of(inner, "color"),
        );
        assert!(ink.contrast(on) >= MIN_CONTRAST, "{out}");
        // A link in a coloured box, without a colour of its own.
        let out = dark(
            "<div style=\"background-color:#ff6600\"><a href=\"https://example.com/\">Go</a></div>",
        );
        let on = colour_of(&out, "background-color");
        let anchor = colour_of(&out[out.find("<a").unwrap()..], "color");
        assert!(anchor.contrast(on) >= MIN_CONTRAST, "{out}");
        // `inherit` on a link is the text around it, not the link colour.
        let out = dark(
            "<p style=\"color:#ffffff;background-color:#000000\">\
             <a href=\"https://example.com/\" style=\"color:inherit\">Go</a></p>",
        );
        let anchor = colour_of(&out[out.find("<a").unwrap()..], "color");
        assert_eq!(anchor, Rgb(0xff, 0xff, 0xff), "{out}");
    }

    #[test]
    fn text_the_sender_hid_stays_hidden() {
        let out = dark("<p style=\"color:#ffffff\">Preview words</p>");
        assert_eq!(colour_of(&out, "color"), PAGE);
        let out = dark("<font color=\"white\">x</font>");
        assert_eq!(colour_of(&out, "color"), PAGE);
    }

    #[test]
    fn see_through_colours_are_what_they_look_like() {
        for none in ["transparent", "rgba(0,0,0,0)", "#ffffff00", "initial"] {
            let out = dark(&format!("<p style=\"background-color:{none}\">x</p>"));
            assert_eq!(out, "<p>x</p>", "{none}");
        }
        // A tenth of black over white is a light grey.
        let out = dark("<p style=\"background-color:rgba(0,0,0,0.1)\">x</p>");
        assert_eq!(
            colour_of(&out, "background-color"),
            background(Rgb(0xe6, 0xe6, 0xe6))
        );
    }

    #[test]
    fn lines_are_turned_over_and_the_rest_of_a_style_is_kept() {
        let out = dark(
            "<td style=\"border:1px solid #eeeeee;border-color:rgb(0, 0, 0) red;\
             padding:4px;font-family:'Segoe UI',Arial\" width=\"50%\">x</td>",
        );
        assert!(out.starts_with("<td width=\"50%\" style=\"border:1px solid #"));
        assert!(
            out.contains(";padding:4px;font-family:'Segoe UI',Arial\""),
            "{out}"
        );
        assert!(!out.contains("#eeeeee") && !out.contains("red") && !out.contains("rgb("));
    }

    /// What the sanitiser writes for the shared corpus is always read, and
    /// only colours change: the text and every other attribute stay.
    #[test]
    fn the_sanitisers_corpus_is_read() {
        let corpus: serde_json::Value =
            serde_json::from_str(include_str!("../../../api/html-mail-vectors.json")).unwrap();
        let mut seen = 0;
        for case in corpus["cases"].as_array().unwrap() {
            let Some(exact) = case["exact"].as_str() else {
                continue;
            };
            let out = darken(exact).unwrap_or_else(|| panic!("{}", case["name"]));
            let text = |h: &str| -> String {
                h.split('<')
                    .map(|p| p.split_once('>').map_or(p, |(_, t)| t))
                    .collect()
            };
            assert_eq!(text(&out), text(exact), "{}", case["name"]);
            seen += 1;
        }
        assert!(seen > 20, "{seen}");
    }

    #[test]
    fn anything_unexpected_is_refused() {
        for html in [
            "<p>",
            "</p>",
            "<p></div>",
            "<p class='x'></p>",
            "<p a=b></p>",
            "<P></P>",
            "<!-- x -->",
            "<p style=\"color:red\"",
            "a < b",
            "<p\nstyle=\"\"></p>",
        ] {
            assert_eq!(darken(html), None, "{html}");
        }
    }

    #[test]
    fn legacy_attribute_colours_follow_html() {
        let colour = |v: &str| attribute_colour(v).map(|c| c.rgb);
        assert_eq!(colour("ffffff"), Some(Rgb(255, 255, 255)));
        assert_eq!(colour("chucknorris"), Some(Rgb(0xc0, 0, 0)));
        assert_eq!(colour("#abc"), Some(Rgb(0xaa, 0xbb, 0xcc)));
        assert_eq!(colour("transparent"), None);
    }
}
