#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ColorInfo {
    pub normalized_hex: String,
    pub original_format: String,
    pub rgb: (u8, u8, u8),
}

pub fn parse_color(text: &str) -> Option<ColorInfo> {
    parse_inner(text, true)
}
pub fn parse_css_color(text: &str) -> Option<ColorInfo> {
    parse_inner(text, false)
}
pub fn rgb_text((r, g, b): (u8, u8, u8)) -> String {
    format!("rgb({r}, {g}, {b})")
}

fn mk(rgb: (u8, u8, u8), fmt: &str) -> Option<ColorInfo> {
    let hex = format!("#{:02x}{:02x}{:02x}", rgb.0, rgb.1, rgb.2);
    Some(ColorInfo {
        normalized_hex: hex,
        original_format: fmt.into(),
        rgb,
    })
}

fn parse_inner(text: &str, non_css_hex: bool) -> Option<ColorInfo> {
    let raw = text.trim();
    if raw.is_empty() || raw.len() > 64 {
        return None;
    }
    let hex = raw.strip_prefix('#').or_else(|| {
        non_css_hex.then(|| {
            raw.strip_prefix("0x")
                .or_else(|| raw.strip_prefix("0X"))
                .unwrap_or(raw)
        })
    });
    if let Some(h) = hex
        && matches!(h.len(), 3 | 6 | 8)
        && h.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let p = |i, n| u8::from_str_radix(&h[i..i + n], 16).unwrap();
        let rgb = if h.len() == 3 {
            (p(0, 1) * 17, p(1, 1) * 17, p(2, 1) * 17)
        } else {
            (p(0, 2), p(2, 2), p(4, 2))
        };
        return mk(rgb, "hex");
    }
    if let Some((n, body)) = raw.split_once('(')
        && matches!(n.trim().to_ascii_lowercase().as_str(), "rgb" | "rgba")
        && let Some(inner) = body.strip_suffix(')')
    {
        let mut p = inner.split(',').map(str::trim);
        let ch = |v: &str| {
            (!v.is_empty() && v.len() <= 3 && v.bytes().all(|b| b.is_ascii_digit()))
                .then(|| v.parse().ok())
                .flatten()
        };
        let rgb = (ch(p.next()?)?, ch(p.next()?)?, ch(p.next()?)?);
        if let Some(a) = p.next() {
            let f: f32 = (!a.is_empty() && !a.starts_with(['+', '-']))
                .then(|| a.parse().ok())
                .flatten()?;
            if !(0.0..=1.0).contains(&f) {
                return None;
            }
        }
        if p.next().is_none() {
            return mk(rgb, "rgb");
        }
    }
    let named = "black:000000 white:ffffff red:ff0000 green:008000 blue:0000ff transparent:000000 rebeccapurple:663399";
    let (n, h) = named
        .split(' ')
        .filter_map(|p| p.split_once(':'))
        .find(|(n, _)| raw.eq_ignore_ascii_case(n))?;
    let p = |i| u8::from_str_radix(&h[i..i + 2], 16).ok();
    mk((p(0)?, p(2)?, p(4)?), n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgb_and_strict_css() {
        let c = parse_color("#f0a").unwrap();
        assert_eq!(
            (c.normalized_hex.as_str(), c.rgb),
            ("#ff00aa", (255, 0, 170))
        );
        assert_eq!(
            parse_color("rgb(195, 251, 91)").unwrap().normalized_hex,
            "#c3fb5b"
        );
        assert_eq!(
            parse_color("rgba(30, 30, 32, 1.0)").unwrap().normalized_hex,
            "#1e1e20"
        );
        assert!(
            parse_css_color("#ff00aa").is_some()
                && parse_css_color("0xff00aa").is_none()
                && parse_css_color("deadbeef").is_none()
        );
    }
}
