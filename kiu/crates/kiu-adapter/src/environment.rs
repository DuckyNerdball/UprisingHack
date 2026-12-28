//! What the probe says about a draw's light, fog and textures.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use kiu_engine::geometry::{ResourceVersion, TextureFormat, TextureKey, TextureResource};
use kiu_engine::lighting::{DrawCamera, DrawEnvironment, Fog, FogTable, Hemisphere, Light, Table, to_world};
use kiu_engine::material::Texture;
use serde::de::Error;
use serde::{Deserialize, Deserializer};

use crate::feed::Camera;
use crate::Failure;

/// GPU registers by number, which a capture names in hexadecimal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registers(pub BTreeMap<usize, u32>);

impl Registers {
    /// One that was not sent is zero.
    pub fn get(&self, register: usize) -> u32 {
        self.0.get(&register).copied().unwrap_or(0)
    }
}

impl<'de> Deserialize<'de> for Registers {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Registers, D::Error> {
        let named = HashMap::<String, u32>::deserialize(from)?;
        let number = |(name, value): (String, u32)| {
            Ok((
                usize::from_str_radix(&name, 16).map_err(D::Error::custom)?,
                value,
            ))
        };
        named
            .into_iter()
            .map(number)
            .collect::<Result<_, _>>()
            .map(Registers)
    }
}

/// A key or an address, which a capture writes in hexadecimal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Hex(pub u64);

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Hex, D::Error> {
        let text = String::deserialize(from)?;
        u64::from_str_radix(&text, 16)
            .map(Hex)
            .map_err(D::Error::custom)
    }
}

#[derive(Default)]
pub struct Tables {
    light: HashMap<u64, Arc<Table>>,
    fog: HashMap<u64, Arc<FogTable>>,
}

#[derive(Clone, Deserialize)]
pub struct LightEvent {
    pub state: Registers,
    /// by the PICA200's numbers. Older captures have only the first two.
    pub tables: Vec<Option<Hex>>,
}

#[derive(Clone, Deserialize)]
pub struct FogEvent {
    pub state: Registers,
    pub table: Option<Hex>,
    /// the projection's, for z and w
    pub rows: [[f32; 4]; 2],
}

/// As the draw's uniforms and registers had it: directions are the view's, and the
/// projector starts from places relative to the camera.
#[derive(Clone, Deserialize)]
pub struct EnvironmentEvent {
    pub view: [[f32; 4]; 3],
    pub hemisphere: Option<[[f32; 4]; 3]>,
    pub projector: Option<[[f32; 4]; 4]>,
    /// the second texture unit's
    pub second_projector: Option<[[f32; 4]; 4]>,
    pub light: Option<LightEvent>,
    pub fog: Option<FogEvent>,
    /// what an effect is drawn with, and the left, top, right and bottom of the only part of the picture it draws in,
    /// as shares of it
    #[serde(default)]
    pub camera: Option<(Camera, Option<[f32; 4]>)>,
}

impl Tables {
    /// Tables of light have 256 words and those of fog 128.
    pub fn insert(&mut self, key: u64, words: &[u32]) -> Result<(), Failure> {
        if let Ok(words) = <&[u32; 256]>::try_from(words) {
            self.light.insert(key, Arc::new(Table::decode(words)));
        } else {
            let words = words.try_into().map_err(|_| "a table of another size")?;
            self.fog.insert(key, Arc::new(FogTable::decode_fog(words)));
        }
        Ok(())
    }

    pub fn contains(&self, key: u64) -> bool {
        self.light.contains_key(&key) || self.fog.contains_key(&key)
    }

    pub fn count(&self) -> usize {
        self.light.len() + self.fog.len()
    }
}

/// The images at each address and count of levels. One address may be used with several counts.
#[derive(Default)]
pub struct Images(HashMap<(u32, u32), TextureKey>);

impl Images {
    pub fn insert(&mut self, address: u32, levels: usize, key: TextureKey) {
        self.0.insert((address, levels as u32), key);
    }

    pub fn find(&self, texture: &Texture) -> Option<TextureKey> {
        let at = |levels| self.0.get(&(texture.address, levels));
        // older captures have only the first level
        at(texture.levels()).or_else(|| at(1)).copied()
    }
}

/// `counts` are of faces, 6 for a cube, and levels.
pub fn texture(
    key: TextureKey,
    size: [u32; 2],
    counts: [usize; 2],
    rgba: &[u8],
) -> Result<TextureResource, Failure> {
    let (version, format) = (ResourceVersion(0), TextureFormat::Rgba8Unorm);
    let made = TextureResource::from_bytes(key, version, size, format, counts, rgba);
    Ok(made.map_err(|e| format!("{e:?}"))?)
}

impl EnvironmentEvent {
    /// `offset` is the camera's place in the world, negated.
    pub fn read(&self, tables: &Tables, offset: [f32; 3]) -> Result<DrawEnvironment, Failure> {
        let mut view = [0.0; 12];
        view.copy_from_slice(self.view.as_flattened());
        let light = match &self.light {
            None => None,
            Some(event) => {
                let light = Light::decode(
                    |register| event.state.get(register),
                    |number| {
                        let key = (*event.tables.get(number)?)?;
                        tables.light.get(&key.0).cloned()
                    },
                    &view,
                );
                let mut light = light.map_err(|e| format!("{e:X?}"))?;
                for place in light.sources.iter_mut().flat_map(|s| &mut s.place) {
                    for (place, offset) in place.iter_mut().zip(offset) {
                        *place -= offset;
                    }
                }
                Some(light)
            }
        };
        let fog = match &self.fog {
            None => None,
            Some(event) => {
                let table = event.table.and_then(|key| tables.fog.get(&key.0));
                let read = |register| event.state.get(register);
                Fog::decode(read, table.cloned(), event.rows).map_err(|e| format!("{e:X?}"))?
            }
        };
        let hemisphere = self.hemisphere.map(|[ground, sky, up]| Hemisphere {
            ground: [ground[0], ground[1], ground[2]],
            sky: [sky[0], sky[1], sky[2]],
            up: to_world(&view, [up[0], up[1], up[2]]),
            bias: up[3],
        });
        let project = |rows: [[f32; 4]; 4]| {
            let mut matrix = [0.0; 12];
            for (i, row) in matrix.chunks_mut(4).enumerate() {
                for (k, value) in row.iter_mut().enumerate() {
                    *value = rows[i][k] + if i < 2 { rows[3][i] * rows[2][k] } else { 0.0 };
                }
                let moved = (0..3).map(|k| f64::from(row[k]) * f64::from(offset[k]));
                row[3] = (f64::from(row[3]) + moved.sum::<f64>()) as f32;
            }
            matrix
        };
        Ok(DrawEnvironment {
            camera: self.camera.map(|(camera, clip)| DrawCamera {
                view: camera.world_view(offset),
                projection: camera.projection(),
                clip,
            }),
            light,
            hemisphere,
            projector: self.projector.map(project),
            second_projector: self.second_projector.map(project),
            fog,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_captures_numbers_are_hexadecimal() {
        let state: Registers = serde_json::from_str(r#"{"0C0": 5, "101": 9}"#).unwrap();
        assert_eq!((state.get(0xC0), state.get(0x101), state.get(1)), (5, 9, 0));
        assert_eq!(serde_json::from_str::<Hex>(r#""00FF""#).unwrap(), Hex(255));
        assert!(serde_json::from_str::<Registers>(r#"{"xyz": 5}"#).is_err());
        assert!(serde_json::from_str::<Hex>("255").is_err());
    }

    #[test]
    fn tables_are_told_apart_by_their_size() {
        let mut tables = Tables::default();
        tables.insert(1, &[0; 256]).unwrap();
        tables.insert(2, &[0; 128]).unwrap();
        assert!(tables.insert(3, &[0; 64]).is_err());
        assert_eq!(
            (tables.light.len(), tables.fog.len(), tables.count()),
            (1, 1, 2)
        );
        assert!(tables.contains(1) && tables.contains(2) && !tables.contains(3));
    }
}
