//! Minimal `#![no_std]` in-memory serde `Deserializer` companion to [`super::harness`].

use serde::de::IntoDeserializer;

struct ValSeqDe(alloc::vec::IntoIter<super::harness::TestVal>);

impl<'de> serde::de::SeqAccess<'de> for ValSeqDe {
    type Error = super::harness::TestSerdeErr;

    fn next_element_seed<T: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        match self.0.next() {
            Some(v) => seed.deserialize(v).map(Some),
            None => Ok(None),
        }
    }
}

struct ValMapDe {
    iter: alloc::collections::btree_map::IntoIter<alloc::string::String, super::harness::TestVal>,
    pending: Option<super::harness::TestVal>,
}

impl<'de> serde::de::MapAccess<'de> for ValMapDe {
    type Error = super::harness::TestSerdeErr;

    fn next_key_seed<K: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.iter.next() {
            Some((k, v)) => {
                self.pending = Some(v);
                seed.deserialize(k.into_deserializer()).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let val = self.pending.take().ok_or_else(|| {
            super::harness::TestSerdeErr(alloc::string::String::from("missing map value"))
        })?;
        seed.deserialize(val)
    }
}

impl<'de> serde::de::Deserializer<'de> for super::harness::TestVal {
    type Error = super::harness::TestSerdeErr;

    fn deserialize_any<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self {
            Self::Null => visitor.visit_unit(),
            Self::Bool(b) => visitor.visit_bool(b),
            Self::U64(n) => visitor.visit_u64(n),
            Self::I64(n) => visitor.visit_i64(n),
            Self::Str(s) => visitor.visit_string(s),
            Self::Seq(items) => visitor.visit_seq(ValSeqDe(items.into_iter())),
            Self::Map(map) => visitor.visit_map(ValMapDe {
                iter: map.into_iter(),
                pending: None,
            }),
        }
    }

    fn deserialize_option<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self {
            Self::Null => visitor.visit_none(),
            other => visitor.visit_some(other),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct newtype_struct seq tuple tuple_struct
        map struct enum identifier ignored_any
    }
}

pub(crate) fn serde_roundtrip<T>(value: &T) -> Result<T, super::harness::TestSerdeErr>
where
    T: serde::Serialize + for<'de> serde::Deserialize<'de>,
{
    let encoded = value.serialize(super::harness::ValSerializer)?;
    T::deserialize(encoded)
}
