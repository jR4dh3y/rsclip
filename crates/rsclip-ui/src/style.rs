use std::cell::RefCell;

use anyhow::{Result, bail};
use gtk4::{self as gtk, gdk};
use rsclip_core::{AppConfig, UiColors, colors::parse_css_color};

thread_local! { static CSS_PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) }; }

pub(crate) fn load_css(config: &AppConfig) -> Result<()> {
    let css = build_css(config)?;
    CSS_PROVIDER.with(|slot| {
        let p = slot
            .borrow_mut()
            .get_or_insert_with(|| {
                let p = gtk::CssProvider::new();
                if let Some(d) = gdk::Display::default() {
                    gtk::style_context_add_provider_for_display(
                        &d,
                        &p,
                        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
                    );
                }
                p
            })
            .clone();
        p.load_from_data(&css);
    });
    Ok(())
}

macro_rules! theme_colors {
    ($( $field:ident => $default:expr ),* $(,)?) => {
        const THEME_COLORS: &[(&str, &str, fn(&UiColors) -> Option<&str>)] = &[ $( (stringify!($field), $default, |c| c.$field.as_deref()), )* ];
    };
}

theme_colors!(
    shell_bg => "rgba(30, 30, 32, 0.70)", shell_border => "rgba(220, 217, 231, 0.14)",
    surface => "#2a2a2c", surface_subtle => "rgba(42, 42, 44, 0.54)",
    surface_overlay => "#1e1e20", preview_bg => "rgba(30, 30, 32, 0.40)",
    preview_text_bg => "rgba(12, 12, 14, 0.34)", scrim_bg => "rgba(12, 12, 14, 0.42)",
    text => "#dcd9e7", text_strong => "#f0eafd", text_muted => "#9c96ad",
    text_selected_muted => "#c8bed6", border => "#4a4653",
    border_subtle => "rgba(220, 217, 231, 0.08)", border_preview => "rgba(220, 217, 231, 0.10)",
    border_dialog => "#5c516b", hover_bg => "#3b304a", selected_bg => "#453657",
    accent => "#c3fb5b", accent_hover => "#d4ff76", accent_text => "#11130f",
    destructive => "#6f2d38", destructive_border => "#9a4350", destructive_text => "#fff1f3",
);

pub(crate) fn build_css(config: &AppConfig) -> Result<String> {
    let mut css = String::with_capacity(4096);
    for &(name, default_val, getter) in THEME_COLORS {
        let raw = getter(&config.ui.colors).unwrap_or(default_val).trim();
        let parsed = parse_css_color(raw)
            .ok_or_else(|| anyhow::anyhow!("invalid ui.colors.{name}: expected CSS color"))?;
        let value = if name == "shell_bg"
            && let Some(op) = config.ui.background_opacity
        {
            if !(op.is_finite() && (0.0..=1.0).contains(&op)) {
                bail!("invalid ui.background_opacity: expected a number from 0.0 to 1.0");
            }
            let a = format!("{op:.3}");
            let a = a.trim_end_matches('0').trim_end_matches('.');
            let (r, g, b) = parsed.rgb;
            format!("rgba({r}, {g}, {b}, {a})")
        } else {
            raw.to_string()
        };
        css.push_str(&format!("@define-color {name} {value};\n"));
    }
    css.push('\n');
    css.push_str(include_str!("../resources/css/rsclip.css"));
    Ok(css)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_css_validates_strict_colors_and_opacity() {
        let css = build_css(&AppConfig::default()).unwrap();
        for &(name, _, _) in THEME_COLORS {
            assert!(css.contains(&format!("@define-color {name} ")));
        }
        let mut cfg = AppConfig::default();
        cfg.ui.background_opacity = Some(0.42);
        cfg.ui.colors.shell_bg = Some("#203040".into());
        cfg.ui.colors.accent = Some("#ff00aa".into());
        let css = build_css(&cfg).unwrap();
        assert!(
            css.contains("@define-color shell_bg rgba(32, 48, 64, 0.42);")
                && css.contains("@define-color accent #ff00aa;")
        );
        for bad in ["not-a-color", "0xff00aa", "deadbeef"] {
            let mut c = AppConfig::default();
            c.ui.colors.accent = Some(bad.into());
            assert!(format!("{:#}", build_css(&c).unwrap_err()).contains("ui.colors.accent"));
        }
        let mut bad_op = AppConfig::default();
        bad_op.ui.background_opacity = Some(1.2);
        assert!(format!("{:#}", build_css(&bad_op).unwrap_err()).contains("ui.background_opacity"));
    }
}
