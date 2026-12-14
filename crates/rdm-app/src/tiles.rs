//! The remote picture as a grid of GPU images, so a change re-uploads only the tiles it
//! touches instead of the whole desktop.

use std::sync::Arc;

use gpui_kit::RenderImage;
use rdm_session::{FrameBuffer, Rect};

/// Tile edge in remote pixels.
pub const TILE: u32 = 256;

/// Pixels of the neighbouring tiles copied around each tile. When the picture is scaled,
/// the GPU blends each pixel with its neighbours; with this border, a tile's edge blends
/// with the real pixels next to it rather than with nothing, which would show as lines.
/// The border is drawn under a clip, so only the tile's own area appears.
pub const BORDER: u32 = 2;

pub struct TileGrid {
    pub width: u32,
    pub height: u32,
    cols: u32,
    images: Vec<Option<Arc<RenderImage>>>,
}

impl TileGrid {
    pub fn new(width: u32, height: u32) -> Self {
        let cols = width.div_ceil(TILE);
        let rows = height.div_ceil(TILE);
        Self {
            width,
            height,
            cols,
            images: vec![None; (cols * rows) as usize],
        }
    }

    /// True once every tile has a picture.
    pub fn is_complete(&self) -> bool {
        !self.images.is_empty() && self.images.iter().all(Option::is_some)
    }

    /// The area tile `index` covers.
    pub fn tile_rect(&self, index: usize) -> Rect {
        let col = index as u32 % self.cols;
        let row = index as u32 / self.cols;
        let x = col * TILE;
        let y = row * TILE;
        Rect {
            x,
            y,
            width: TILE.min(self.width - x),
            height: TILE.min(self.height - y),
        }
    }

    /// The area copied into tile `index`'s image: the tile and its border, within the frame.
    pub fn image_rect(&self, index: usize) -> Rect {
        let tile = self.tile_rect(index);
        let x = tile.x.saturating_sub(BORDER);
        let y = tile.y.saturating_sub(BORDER);
        let right = (tile.x + tile.width + BORDER).min(self.width);
        let bottom = (tile.y + tile.height + BORDER).min(self.height);
        Rect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    /// Indexes of the tiles whose images the given areas touch (borders included), each
    /// once, in order.
    pub fn touched(&self, damage: &[Rect]) -> Vec<usize> {
        let mut hit = vec![false; self.images.len()];
        for rect in damage {
            let right = (rect.x + rect.width + BORDER).min(self.width);
            let bottom = (rect.y + rect.height + BORDER).min(self.height);
            let rect = Rect {
                x: rect.x.saturating_sub(BORDER),
                y: rect.y.saturating_sub(BORDER),
                ..*rect
            };
            if rect.x >= right || rect.y >= bottom {
                continue;
            }
            for row in rect.y / TILE..=(bottom - 1) / TILE {
                for col in rect.x / TILE..=(right - 1) / TILE {
                    hit[(row * self.cols + col) as usize] = true;
                }
            }
        }
        hit.iter()
            .enumerate()
            .filter_map(|(index, &touched)| touched.then_some(index))
            .collect()
    }

    /// Copies tile `index` out of the frame as a new GPU image; returns the image it
    /// replaced, which must be dropped from the GPU at the next paint, and the bytes copied.
    pub fn refresh(
        &mut self,
        index: usize,
        frame: &FrameBuffer,
    ) -> (Option<Arc<RenderImage>>, usize) {
        let rect = self.image_rect(index);
        let stride = frame.width as usize * 4;
        let mut pixels = Vec::with_capacity((rect.width * rect.height * 4) as usize);
        for y in rect.y..rect.y + rect.height {
            let start = y as usize * stride + rect.x as usize * 4;
            pixels.extend_from_slice(&frame.data[start..start + rect.width as usize * 4]);
        }
        let bytes = pixels.len();
        // GPUI's RenderImage holds BGRA bytes, which is what the backend decodes to.
        let Some(buffer) = image::RgbaImage::from_raw(rect.width, rect.height, pixels) else {
            return (None, 0);
        };
        let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            buffer
        )]));
        (self.images[index].replace(image), bytes)
    }

    /// Every tile with a picture: the area it shows, the area its image holds, and the image.
    pub fn pictures(&self) -> Vec<(Rect, Rect, Arc<RenderImage>)> {
        self.images
            .iter()
            .enumerate()
            .filter_map(|(index, image)| {
                image
                    .clone()
                    .map(|image| (self.tile_rect(index), self.image_rect(index), image))
            })
            .collect()
    }

    /// Every image held, for freeing when the grid is replaced.
    pub fn into_images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.images.into_iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::{Rect, TILE, TileGrid};

    #[test]
    fn edge_tiles_are_cut_to_the_frame() {
        let grid = TileGrid::new(600, 300);
        // 3 columns (256, 256, 88) by 2 rows (256, 44).
        assert_eq!(
            grid.tile_rect(2),
            Rect {
                x: 512,
                y: 0,
                width: 88,
                height: TILE
            }
        );
        assert_eq!(
            grid.tile_rect(5),
            Rect {
                x: 512,
                y: 256,
                width: 88,
                height: 44
            }
        );
    }

    #[test]
    fn damage_maps_to_the_tiles_it_touches() {
        let grid = TileGrid::new(600, 300);
        assert_eq!(
            grid.touched(&[Rect {
                x: 10,
                y: 10,
                width: 5,
                height: 5
            }]),
            [0]
        );
        // Within the border of the next tiles.
        assert_eq!(
            grid.touched(&[Rect {
                x: 10,
                y: 10,
                width: 245,
                height: 5
            }]),
            [0, 1]
        );
        assert_eq!(
            grid.image_rect(4),
            Rect {
                x: 254,
                y: 254,
                width: 260,
                height: 46
            }
        );
        // Straddles the first column boundary and both rows.
        assert_eq!(
            grid.touched(&[Rect {
                x: 250,
                y: 250,
                width: 10,
                height: 10
            }]),
            [0, 1, 3, 4]
        );
        // Ends exactly on a boundary: the next tiles' borders are touched.
        assert_eq!(
            grid.touched(&[Rect {
                x: 0,
                y: 0,
                width: 256,
                height: 256
            }]),
            [0, 1, 3, 4]
        );
        // Further than the border from the boundary: only the first tile.
        assert_eq!(
            grid.touched(&[Rect {
                x: 0,
                y: 0,
                width: 250,
                height: 250
            }]),
            [0]
        );
        // Overlapping areas are counted once; anything past the frame is ignored.
        let damage = [
            Rect {
                x: 0,
                y: 0,
                width: 20,
                height: 20,
            },
            Rect {
                x: 5,
                y: 5,
                width: 9000,
                height: 1,
            },
        ];
        assert_eq!(grid.touched(&damage), [0, 1, 2]);
        assert!(
            grid.touched(&[Rect {
                x: 700,
                y: 0,
                width: 10,
                height: 10
            }])
            .is_empty()
        );
    }
}
