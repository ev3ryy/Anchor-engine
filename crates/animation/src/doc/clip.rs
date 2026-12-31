//! Editable `.anim.ron` document and cooking entry points.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::clip::{CookedClip, Looping, RootMotionMode};
use crate::cook::cook_clip_document;
use crate::error::{ClipError, Error};
use crate::rig::Rig;

pub const CLIP_DOCUMENT_VERSION: u32 = 1;

pub const LARGE_ROTATION_GAP_DOT: f32 = 1.0e-6;

fn default_version() -> u32 {
    CLIP_DOCUMENT_VERSION
}

fn default_rotation_epsilon_deg() -> f32 {
    0.1
}

fn default_translation_epsilon() -> f32 {
    0.0005
}

mod array3 {
    use super::*;

    pub fn serialize<S: Serializer>(value: &[f32; 3], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(value.iter().copied())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f32; 3], D::Error> {
        let values = Vec::<f32>::deserialize(deserializer)?;
        if values.len() != 3 {
            return Err(serde::de::Error::invalid_length(
                values.len(),
                &"3 elements",
            ));
        }
        let mut out = [0.0; 3];
        out.copy_from_slice(&values);
        Ok(out)
    }
}

mod array4 {
    use super::*;

    pub fn serialize<S: Serializer>(value: &[f32; 4], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(value.iter().copied())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f32; 4], D::Error> {
        let values = Vec::<f32>::deserialize(deserializer)?;
        if values.len() != 4 {
            return Err(serde::de::Error::invalid_length(
                values.len(),
                &"4 elements",
            ));
        }
        let mut out = [0.0; 4];
        out.copy_from_slice(&values);
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterpolationDocument {
    #[default]
    Linear,
    Step,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakeDocument {
    #[serde(default = "default_rotation_epsilon_deg")]
    pub rotation_epsilon_deg: f32,
    #[serde(default = "default_translation_epsilon")]
    pub translation_epsilon: f32,
}

impl Default for BakeDocument {
    fn default() -> Self {
        Self {
            rotation_epsilon_deg: default_rotation_epsilon_deg(),
            translation_epsilon: default_translation_epsilon(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChannelDocument<K> {
    pub interpolation: InterpolationDocument,
    pub keys: Vec<K>,
}

impl<K> Default for ChannelDocument<K> {
    fn default() -> Self {
        Self {
            interpolation: InterpolationDocument::Linear,
            keys: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum ChannelField {
    Interpolation,
    Keys,
}

impl<'de, K: Deserialize<'de>> Deserialize<'de> for ChannelDocument<K> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, MapAccess, SeqAccess, Visitor};
        use std::marker::PhantomData;

        struct ChannelVisitor<K>(PhantomData<K>);

        impl<'de, K: Deserialize<'de>> Visitor<'de> for ChannelVisitor<K> {
            type Value = ChannelDocument<K>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a key sequence or a channel map with keys/interpolation")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut keys = Vec::new();
                while let Some(key) = seq.next_element::<K>()? {
                    keys.push(key);
                }
                Ok(ChannelDocument {
                    interpolation: InterpolationDocument::Linear,
                    keys,
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut interpolation = InterpolationDocument::Linear;
                let mut interpolation_seen = false;
                let mut keys: Option<Vec<K>> = None;
                while let Some(field) = map.next_key::<ChannelField>()? {
                    match field {
                        ChannelField::Interpolation => {
                            if interpolation_seen {
                                return Err(de::Error::duplicate_field("interpolation"));
                            }
                            interpolation_seen = true;
                            interpolation = map.next_value()?;
                        }
                        ChannelField::Keys => {
                            if keys.is_some() {
                                return Err(de::Error::duplicate_field("keys"));
                            }
                            keys = Some(map.next_value()?);
                        }
                    }
                }
                let keys = keys.ok_or_else(|| de::Error::missing_field("keys"))?;
                Ok(ChannelDocument { interpolation, keys })
            }
        }

        deserializer.deserialize_any(ChannelVisitor(PhantomData))
    }
}

impl<K: Serialize> Serialize for ChannelDocument<K> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.interpolation == InterpolationDocument::Linear {
            self.keys.serialize(serializer)
        } else {
            use serde::ser::SerializeStruct;
            let mut state = serializer.serialize_struct("ChannelDocument", 2)?;
            state.serialize_field("interpolation", &self.interpolation)?;
            state.serialize_field("keys", &self.keys)?;
            state.end()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorKeyDocument {
    pub time: f32,
    #[serde(with = "array3")]
    pub value: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationKeyDocument {
    pub time: f32,
    #[serde(with = "array4")]
    pub value: [f32; 4],
}

pub type VectorChannelDocument = ChannelDocument<VectorKeyDocument>;
pub type RotationChannelDocument = ChannelDocument<RotationKeyDocument>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackDocument {
    pub joint: String,
    #[serde(default)]
    pub translation: VectorChannelDocument,
    #[serde(default)]
    pub rotation: RotationChannelDocument,
    #[serde(default)]
    pub scale: VectorChannelDocument,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventDocument {
    pub time: f32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipDocument {
    #[serde(default = "default_version")]
    pub version: u32,
    pub guid: String,
    pub name: String,
    pub rig: String,
    pub duration: f32,
    #[serde(default)]
    pub looping: Looping,
    #[serde(default)]
    pub root_motion: RootMotionMode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub additive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additive_reference: Option<String>,
    #[serde(default)]
    pub bake: BakeDocument,
    #[serde(default)]
    pub events: Vec<EventDocument>,
    #[serde(default)]
    pub tracks: Vec<TrackDocument>,
}

impl ClipDocument {
    pub fn parse(text: &str) -> Result<Self, Error> {
        ron::Options::default()
            .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
            .from_str(text)
            .map_err(|error| ClipError::Parse(error.to_string()).into())
    }

    pub fn format(&self) -> Result<String, Error> {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|error| ClipError::Parse(error.to_string()).into())
    }

    pub fn cook(&self, rig: &Rig) -> Result<CookedClip, Error> {
        cook_clip_document(self, rig)
    }

    pub fn cook_with_reference(
        &self,
        rig: &Rig,
        reference: Option<&crate::clip::Clip>,
    ) -> Result<CookedClip, Error> {
        crate::cook::cook_clip_document_with_reference(self, rig, reference)
    }

    pub fn validate(&self, rig: &Rig) -> Result<(), Error> {
        self.cook(rig).map(|_| ())
    }
}

pub fn parse_clip_document(text: &str) -> Result<ClipDocument, Error> {
    ClipDocument::parse(text)
}

pub fn format_clip_document(document: &ClipDocument) -> Result<String, Error> {
    document.format()
}
