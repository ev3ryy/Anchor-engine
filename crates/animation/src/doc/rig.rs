//! Editable `.rig.ron` document and conversion to the runtime [`Rig`].

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Error, RigError};
use crate::math::{Quat, Transform, Vec3};
use crate::rig::{Rig, RigJoint};

pub const RIG_DOCUMENT_VERSION: u32 = 1;

fn default_version() -> u32 {
    RIG_DOCUMENT_VERSION
}

fn default_translation() -> [f32; 3] {
    [0.0, 0.0, 0.0]
}

fn default_rotation() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

fn default_scale() -> [f32; 3] {
    [1.0, 1.0, 1.0]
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointDocument {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default = "default_translation", with = "array3")]
    pub translation: [f32; 3],
    #[serde(default = "default_rotation", with = "array4")]
    pub rotation: [f32; 4],
    #[serde(default = "default_scale", with = "array3")]
    pub scale: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigDocument {
    #[serde(default = "default_version")]
    pub version: u32,
    pub guid: String,
    pub name: String,
    pub joints: Vec<JointDocument>,
}

impl RigDocument {
    pub fn parse(text: &str) -> Result<Self, Error> {
        ron::Options::default()
            .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
            .from_str(text)
            .map_err(|error| RigError::Parse(error.to_string()).into())
    }

    pub fn format(&self) -> Result<String, Error> {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|error| RigError::Parse(error.to_string()).into())
    }

    pub fn validate(&self) -> Result<(), Error> {
        self.to_rig().map(|_| ())
    }

    pub fn to_rig(&self) -> Result<Rig, Error> {
        if self.version != RIG_DOCUMENT_VERSION {
            return Err(RigError::InvalidVersion(self.version).into());
        }
        if !valid_guid(&self.guid) {
            return Err(RigError::InvalidGuid(self.guid.clone()).into());
        }
        let joints = self
            .joints
            .iter()
            .map(|joint| RigJoint {
                name: joint.name.clone(),
                parent: joint.parent.clone(),
                rest: Transform {
                    translation: Vec3::new(
                        joint.translation[0],
                        joint.translation[1],
                        joint.translation[2],
                    ),
                    rotation: Quat::new(
                        joint.rotation[0],
                        joint.rotation[1],
                        joint.rotation[2],
                        joint.rotation[3],
                    ),
                    scale: Vec3::new(joint.scale[0], joint.scale[1], joint.scale[2]),
                },
            })
            .collect();
        Rig::from_joints(&self.name, joints)
    }
}

pub fn parse_rig_document(text: &str) -> Result<RigDocument, Error> {
    RigDocument::parse(text)
}

pub fn format_rig_document(document: &RigDocument) -> Result<String, Error> {
    document.format()
}

pub(crate) fn valid_guid(text: &str) -> bool {
    let hyphenated = text.len() == 36;
    if !hyphenated && text.len() != 32 {
        return false;
    }
    let bytes = text.as_bytes();
    if hyphenated
        && (bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-')
    {
        return false;
    }
    bytes
        .iter()
        .filter(|byte| **byte != b'-')
        .all(u8::is_ascii_hexdigit)
}
