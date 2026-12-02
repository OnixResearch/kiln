//! Minimal `#![no_std]` in-memory serde value tree and compound serializers for testing.

use alloc::string::ToString;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum TestVal {
    Null,
    Bool(bool),
    U64(u64),
    I64(i64),
    Str(alloc::string::String),
    Seq(alloc::vec::Vec<TestVal>),
    Map(alloc::collections::BTreeMap<alloc::string::String, TestVal>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TestSerdeErr(pub(super) alloc::string::String);

impl core::fmt::Display for TestSerdeErr {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::error::Error for TestSerdeErr {}

impl serde::ser::Error for TestSerdeErr {
    fn custom<T: core::fmt::Display>(msg: T) -> Self {
        Self(alloc::format!("{msg}"))
    }
}

impl serde::de::Error for TestSerdeErr {
    fn custom<T: core::fmt::Display>(msg: T) -> Self {
        Self(alloc::format!("{msg}"))
    }
}

pub(super) struct ValSerializer;

pub(super) struct SeqSer {
    items: alloc::vec::Vec<TestVal>,
}

impl SeqSer {
    pub(super) fn with_capacity(len: usize) -> Self {
        Self {
            items: alloc::vec::Vec::with_capacity(len),
        }
    }
}

pub(super) struct MapSer {
    map: alloc::collections::BTreeMap<alloc::string::String, TestVal>,
    pending_key: Option<alloc::string::String>,
}

impl MapSer {
    pub(super) fn new() -> Self {
        Self {
            map: alloc::collections::BTreeMap::new(),
            pending_key: None,
        }
    }
}

impl serde::ser::SerializeSeq for SeqSer {
    type Ok = TestVal;
    type Error = TestSerdeErr;

    fn serialize_element<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.items.push(value.serialize(ValSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(TestVal::Seq(self.items))
    }
}

impl serde::ser::SerializeTuple for SeqSer {
    type Ok = TestVal;
    type Error = TestSerdeErr;

    fn serialize_element<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.items.push(value.serialize(ValSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(TestVal::Seq(self.items))
    }
}

impl serde::ser::SerializeTupleStruct for SeqSer {
    type Ok = TestVal;
    type Error = TestSerdeErr;

    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.items.push(value.serialize(ValSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(TestVal::Seq(self.items))
    }
}

impl serde::ser::SerializeTupleVariant for SeqSer {
    type Ok = TestVal;
    type Error = TestSerdeErr;

    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.items.push(value.serialize(ValSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(TestVal::Seq(self.items))
    }
}

impl serde::ser::SerializeMap for MapSer {
    type Ok = TestVal;
    type Error = TestSerdeErr;

    fn serialize_key<T: ?Sized + serde::Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        match key.serialize(ValSerializer)? {
            TestVal::Str(s) => {
                self.pending_key = Some(s);
                Ok(())
            }
            TestVal::Null
            | TestVal::Bool(_)
            | TestVal::U64(_)
            | TestVal::I64(_)
            | TestVal::Seq(_)
            | TestVal::Map(_) => Err(TestSerdeErr(alloc::string::String::from(
                "map key must be string",
            ))),
        }
    }

    fn serialize_value<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), Self::Error> {
        let key = self
            .pending_key
            .take()
            .ok_or_else(|| TestSerdeErr(alloc::string::String::from("missing map key")))?;
        self.map.insert(key, value.serialize(ValSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(TestVal::Map(self.map))
    }
}

impl serde::ser::SerializeStruct for MapSer {
    type Ok = TestVal;
    type Error = TestSerdeErr;

    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.map
            .insert(key.to_string(), value.serialize(ValSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(TestVal::Map(self.map))
    }
}

impl serde::ser::SerializeStructVariant for MapSer {
    type Ok = TestVal;
    type Error = TestSerdeErr;

    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.map
            .insert(key.to_string(), value.serialize(ValSerializer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(TestVal::Map(self.map))
    }
}
