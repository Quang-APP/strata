//! Colours. The layers use the International Chronostratigraphic Chart, youngest on top:
//! Quaternary yellow, Paleogene orange, Cretaceous green, Jurassic blue, Triassic purple,
//! Permian red and Carboniferous teal, over a dark basement.

use gpui::{Hsla, Rgba};
use strata_core::scan::LAYER_COUNT;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color(pub f32, pub f32, pub f32);

impl Color {
    pub const fn hex(value: u32) -> Color {
        Color(
            ((value >> 16) & 255) as f32 / 255.0,
            ((value >> 8) & 255) as f32 / 255.0,
            (value & 255) as f32 / 255.0,
        )
    }

    pub fn mix(self, other: Color, amount: f32) -> Color {
        let mix = |a: f32, b: f32| a + (b - a) * amount;
        Color(
            mix(self.0, other.0),
            mix(self.1, other.1),
            mix(self.2, other.2),
        )
    }

    pub fn alpha(self, alpha: f32) -> Hsla {
        Rgba {
            r: self.0,
            g: self.1,
            b: self.2,
            a: alpha.clamp(0.0, 1.0),
        }
        .into()
    }
}

impl From<Color> for Hsla {
    fn from(color: Color) -> Hsla {
        color.alpha(1.0)
    }
}

impl From<Color> for gpui::Background {
    fn from(color: Color) -> gpui::Background {
        color.alpha(1.0).into()
    }
}

const LAYERS: [Color; LAYER_COUNT] = [
    Color::hex(0xF6E05E),
    Color::hex(0xFD9A52),
    Color::hex(0x7FC64E),
    Color::hex(0x34B2C9),
    Color::hex(0xA87DBE),
    Color::hex(0xF25B43),
    Color::hex(0x67A599),
];

/// Text on a layer at full strength, by day and by night.
pub const DARK: Color = Color::hex(0x14201E);

#[derive(Clone, Copy)]
pub struct Palette {
    pub sky_top: Color,
    pub sky_low: Color,
    pub hills: [Color; 2],
    pub ink: Color,
    pub muted: Color,
    pub paper: Color,
    pub well: Color,
    pub rock: Color,
    pub on_rock: Color,
    pub layers: [Color; LAYER_COUNT],
    pub water: Color,
    pub shallow: Color,
    pub magma: Color,
    pub glow: Color,
    /// 0 by day, 1 by night.
    pub night: f32,
}

impl Palette {
    pub fn at(night: f32) -> Palette {
        let pick = |day: u32, dark: u32| Color::hex(day).mix(Color::hex(dark), night);
        Palette {
            sky_top: pick(0x9CC9D6, 0x081013),
            sky_low: pick(0xEAF0E2, 0x24474C),
            hills: [pick(0xC3DAD6, 0x1B373C), pick(0xA3C5C0, 0x142A2F)],
            ink: pick(0x14201E, 0xEAF1EC),
            muted: pick(0x4A5C59, 0x9DB0AB),
            paper: pick(0xF4F7F2, 0x121B1D),
            well: pick(0xE0E8E1, 0x1F2C2F),
            rock: pick(0x26322F, 0x0B1213),
            on_rock: pick(0xDDE7E1, 0xCBD8D2),
            layers: LAYERS.map(|layer| layer.mix(Color::hex(0x0B1213), night * 0.10)),
            water: pick(0x1F8FA6, 0x187A90),
            shallow: pick(0x5CC3D3, 0x2F6E7C),
            magma: Color::hex(0xE23D1E),
            glow: Color::hex(0xFFC23D),
            night,
        }
    }

    /// A layer that stays: sunk most of the way into the bedrock.
    pub fn buried(&self, layer: usize) -> Color {
        self.layers[layer].mix(self.rock, 0.66)
    }

    /// Cool when idle, hot when busy.
    pub fn heat(&self, load: f32) -> Color {
        let cool = self.layers[3];
        let warm = self.glow;
        if load < 0.5 {
            cool.mix(warm, load * 2.0)
        } else {
            warm.mix(self.magma, (load - 0.5) * 2.0)
        }
    }
}
