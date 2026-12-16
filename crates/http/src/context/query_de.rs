use std::collections::BTreeMap;
use std::collections::btree_map::Iter;
use std::fmt;

use serde::de::{
    self, DeserializeOwned, Deserializer, IntoDeserializer, MapAccess, Visitor,
    value::StrDeserializer,
};

#[derive(Debug)]
pub(super) struct QueryDeError;

impl fmt::Display for QueryDeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid query parameters")
    }
}

impl std::error::Error for QueryDeError {}

impl de::Error for QueryDeError {
    fn custom<T: fmt::Display>(_msg: T) -> Self {
        Self
    }
}

pub(super) fn deserialize<T: DeserializeOwned>(map: &BTreeMap<String, String>) -> Result<T, ()> {
    T::deserialize(QueryMapDeserializer { map }).map_err(|_| ())
}

struct QueryMapDeserializer<'a> {
    map: &'a BTreeMap<String, String>,
}

impl<'de> Deserializer<'de> for QueryMapDeserializer<'_> {
    type Error = QueryDeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_map(MapCursor {
            iter: self.map.iter(),
            value: None,
        })
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

struct MapCursor<'a> {
    iter: Iter<'a, String, String>,
    value: Option<&'a str>,
}

impl<'de> MapAccess<'de> for MapCursor<'_> {
    type Error = QueryDeError;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        let Some((key, value)) = self.iter.next() else {
            return Ok(None);
        };
        self.value = Some(value.as_str());
        seed.deserialize(StrDeserializer::<QueryDeError>::new(key.as_str()))
            .map(Some)
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let value = self.value.take().ok_or(QueryDeError)?;
        seed.deserialize(QueryValueDeserializer(value))
    }
}

struct QueryValueDeserializer<'a>(&'a str);

macro_rules! parse_prim {
    ($fn_name:ident, $visit:ident, $ty:ty) => {
        fn $fn_name<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            let parsed = self.0.parse::<$ty>().map_err(|_| QueryDeError)?;
            visitor.$visit(parsed)
        }
    };
}

impl<'de> Deserializer<'de> for QueryValueDeserializer<'_> {
    type Error = QueryDeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_str(self.0)
    }

    parse_prim!(deserialize_bool, visit_bool, bool);
    parse_prim!(deserialize_i8, visit_i8, i8);
    parse_prim!(deserialize_i16, visit_i16, i16);
    parse_prim!(deserialize_i32, visit_i32, i32);
    parse_prim!(deserialize_i64, visit_i64, i64);
    parse_prim!(deserialize_u8, visit_u8, u8);
    parse_prim!(deserialize_u16, visit_u16, u16);
    parse_prim!(deserialize_u32, visit_u32, u32);
    parse_prim!(deserialize_u64, visit_u64, u64);
    parse_prim!(deserialize_f32, visit_f32, f32);
    parse_prim!(deserialize_f64, visit_f64, f64);

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let mut chars = self.0.chars();
        let ch = chars.next().ok_or(QueryDeError)?;
        if chars.next().is_some() {
            return Err(QueryDeError);
        }
        visitor.visit_char(ch)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_some(self)
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if self.0.is_empty() {
            visitor.visit_unit()
        } else {
            Err(QueryDeError)
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_enum(self.0.into_deserializer())
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        str string bytes byte_buf unit_struct seq tuple tuple_struct map struct identifier
    }
}
