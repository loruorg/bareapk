//! What a script asks a picture of the screen. Games have no views to look for.

use std::collections::HashSet;

/// How far a number of a color may lie from the one in the script. Graphics cards differ a little.
const NEAR: u8 = 24;

pub struct Screen {
    width: usize,
    /// Numbers of a pixel.
    samples: usize,
    pixels: Vec<u8>,
}

/// A place and the color that the script wants there: `540 1130 #00ff00`.
#[derive(Debug, PartialEq)]
pub struct Wanted {
    x: usize,
    y: usize,
    color: [u8; 3],
}

impl Wanted {
    pub fn read(text: &str) -> Result<Self, String> {
        let wrong = || format!("`{text}` is not `X Y #RRGGBB`");
        let mut parts = text.split_whitespace();
        let mut number = || parts.next()?.parse().ok();
        let (x, y) = number().zip(number()).ok_or_else(wrong)?;
        let color = parts.next().and_then(|c| c.strip_prefix('#')).filter(|c| c.len() == 6);
        let color = color.and_then(|c| u32::from_str_radix(c, 16).ok()).ok_or_else(wrong)?;
        let [_, r, g, b] = color.to_be_bytes();
        Ok(Self { x, y, color: [r, g, b] })
    }
}

impl Screen {
    pub fn read(png: &[u8]) -> Result<Self, String> {
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let mut pixels = vec![0; reader.output_buffer_size().ok_or("the picture is too large")?];
        let info = reader.next_frame(&mut pixels).map_err(|e| e.to_string())?;
        pixels.truncate(info.buffer_size());
        Ok(Self { width: info.width as usize, samples: info.color_type.samples(), pixels })
    }

    pub fn colors(&self) -> u64 {
        self.pixels.chunks_exact(self.samples).collect::<HashSet<_>>().len() as u64
    }

    /// Whether the color is there, and the one that is.
    pub fn has(&self, wanted: &Wanted) -> Result<(), String> {
        let at = (wanted.y * self.width + wanted.x) * self.samples;
        let there = Some(at).filter(|_| wanted.x < self.width && self.samples >= 3);
        let there = there.and_then(|at| self.pixels.get(at..at + 3));
        let [r, g, b] = there.and_then(|c| <[u8; 3]>::try_from(c).ok()).ok_or("the screen ends before it")?;
        if [r, g, b].iter().zip(wanted.color).all(|(a, b)| a.abs_diff(b) <= NEAR) {
            return Ok(());
        }
        Err(format!("the pixel is #{r:02x}{g:02x}{b:02x}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_have_places_and_colors() {
        let screen = Screen { width: 2, samples: 4, pixels: vec![0, 0, 0, 255, 250, 128, 7, 255] };
        assert!(screen.has(&Wanted::read("1 0 #ff8000").unwrap()).is_ok());
        assert_eq!(screen.has(&Wanted::read("0 0 #ff8000").unwrap()).unwrap_err(), "the pixel is #000000");
        assert!(screen.has(&Wanted::read("2 0 #000000").unwrap()).is_err());
        assert!(screen.has(&Wanted::read("0 1 #000000").unwrap()).is_err());
        assert_eq!(screen.colors(), 2);
        assert!(
            ["", "1 2", "1 2 ff8000", "1 2 #ff80", "a 2 #ff8000"].iter().all(|t| Wanted::read(t).is_err())
        );
    }
}
