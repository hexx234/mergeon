//! Tema de Mergeon sobre gpui-kit.
//!
//! Tema «Señal»: papel blanco y tinta neutra, filetes de 1px y un único color,
//! el naranja señal. Los tokens (claro y oscuro) los genera
//! `native/tools/gen-theme.py`. El tema de gpui-kit cubre lo que pintan sus
//! componentes; [`Palette`] lleva los tokens propios (superficies, selección en
//! tinta, carriles del grafo, diff...) y los alias heredados de shadcn.

mod palette;

use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::{App, Global, Hsla, Rgba, WindowAppearance, rgba};
use mergeon_store::ThemeAccent;

pub use palette::Palette;

const THEME_JSON: &str = include_str!("../../assets/themes/mergeon.json");
const LIGHT_THEME: &str = "Mergeon Light";
const DARK_THEME: &str = "Mergeon Dark";

/// Preferencia de tema del usuario (`settings.theme` en la configuración).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreference {
    #[default]
    Light,
    Dark,
    System,
}

impl ThemePreference {
    pub fn parse(value: &str) -> Self {
        match value {
            "dark" => Self::Dark,
            "system" => Self::System,
            _ => Self::Light,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    /// La preferencia guardada en `settings.theme`.
    pub fn from_store(theme: mergeon_store::Theme) -> Self {
        match theme {
            mergeon_store::Theme::Light => Self::Light,
            mergeon_store::Theme::Dark => Self::Dark,
            mergeon_store::Theme::System => Self::System,
        }
    }
}

struct ActiveAccent(ThemeAccent);

impl Global for ActiveAccent {}

/// El color de marca y el de apoyo de cada paleta de acento.
///
/// Los pares salen de los temas de referencia: el color de marca del proyecto
/// (su acento principal) y un segundo color de su paleta para los degradados.
pub fn accent_colors(accent: ThemeAccent) -> (Rgba, Rgba) {
    match accent {
        // El naranja señal y el azul de enlace de la app.
        ThemeAccent::Signal => (rgba(0xf55900ff), rgba(0x2563ebff)),
        ThemeAccent::GitHub => (rgba(0x2da44eff), rgba(0x58a6ffff)),
        ThemeAccent::Dracula => (rgba(0xbd93f9ff), rgba(0xff79c6ff)),
        ThemeAccent::Nord => (rgba(0x88c0d0ff), rgba(0xb48eadff)),
        ThemeAccent::Solarized => (rgba(0xb58900ff), rgba(0x268bd2ff)),
        ThemeAccent::OneDark => (rgba(0x61afefff), rgba(0xc678ddff)),
        ThemeAccent::Gruvbox => (rgba(0xfe8019ff), rgba(0x8ec07cff)),
        ThemeAccent::TokyoNight => (rgba(0x7aa2f7ff), rgba(0xbb9af7ff)),
    }
}

/// Mezcla `a` y `b` (0 = solo `a`, 1 = solo `b`).
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0., 1.);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

fn luminance(color: Rgba) -> f32 {
    0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
}

/// La paleta base con la familia `primary` (y los degradados suaves, el anillo
/// de foco y `info`) teñida con la paleta de acento.
fn with_accent(mut palette: Palette, accent: ThemeAccent, dark: bool) -> Palette {
    if accent == ThemeAccent::Signal {
        // El tema de la app ya es Señal.
        return palette;
    }
    let (primary, secondary) = accent_colors(accent);
    let white = rgba(0xffffffff);
    let black = rgba(0x000000ff);
    let shift = |color: Rgba, amount: f32| mix(color, if dark { white } else { black }, amount);
    let background = palette.bg_base;

    palette.primary = primary;
    palette.primary_hover = shift(primary, 0.10);
    palette.primary_active = shift(primary, 0.18);
    // Degradado del primario al secundario sobre el fondo, como los fondos
    // suaves del tema.
    palette.primary_soft = mix(mix(primary, secondary, 0.35), background, 0.86);
    palette.primary_soft_border = mix(primary, background, if dark { 0.55 } else { 0.45 });
    palette.primary_soft_foreground = mix(primary, secondary, 0.45);
    palette.primary_text = mix(primary, secondary, 0.5);
    palette.primary_foreground = if luminance(primary) > 0.62 {
        black
    } else {
        white
    };
    palette.ring = primary;
    palette.focus = secondary;
    palette.info = secondary;
    palette
}

struct ActivePalette(Palette);

impl Global for ActivePalette {}

/// Acceso a los tokens propios desde cualquier contexto: `cx.palette().card`.
pub trait ActivePaletteExt {
    fn palette(&self) -> &Palette;
}

impl ActivePaletteExt for App {
    fn palette(&self) -> &Palette {
        &self.global::<ActivePalette>().0
    }
}

pub(crate) fn init(cx: &mut App) {
    if let Err(error) = ThemeRegistry::global_mut(cx).load_themes_from_str(THEME_JSON) {
        log::error!("tema de Mergeon inválido: {error}");
    }
    let registry = ThemeRegistry::global(cx);
    let light = registry.themes().get(LIGHT_THEME).cloned();
    let dark = registry.themes().get(DARK_THEME).cloned();
    {
        let theme = Theme::global_mut(cx);
        if let Some(light) = light {
            theme.light_theme = light;
        }
        if let Some(dark) = dark {
            theme.dark_theme = dark;
        }
    }
    cx.set_global(ActivePalette(palette::LIGHT()));
    apply(ThemePreference::Light, cx);
}

/// Aplica la preferencia de tema con la paleta de acento activa (o Señal).
pub fn apply(preference: ThemePreference, cx: &mut App) {
    let accent = cx
        .try_global::<ActiveAccent>()
        .map(|accent| accent.0)
        .unwrap_or_default();
    apply_theme(preference, accent, cx);
}

/// Aplica la preferencia de tema y la paleta de acento a toda la app.
pub fn apply_theme(preference: ThemePreference, accent: ThemeAccent, cx: &mut App) {
    cx.set_global(ActiveAccent(accent));
    let mode = match preference {
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::System => {
            if matches!(
                cx.window_appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ) {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        }
    };
    let dark = mode.is_dark();
    let base = if dark {
        palette::DARK()
    } else {
        palette::LIGHT()
    };
    cx.set_global(ActivePalette(with_accent(base, accent, dark)));
    Theme::change(mode, None, cx);
    // Las barras de `::-webkit-scrollbar` del original se ven siempre que hay
    // desborde, no solo al pasar el cursor o al hacer scroll.
    Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
}

/// Color con la opacidad multiplicada (equivale a `bg-color/NN` de Tailwind).
pub fn with_alpha(color: impl Into<Hsla>, alpha: f32) -> Hsla {
    let mut color = color.into();
    color.a *= alpha;
    color
}
