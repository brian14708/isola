use isola_runtime::CallbackWriter;
use rquickjs::{Ctx, IntoJs, Value};
use serde::{
    Deserializer, Serialize,
    de::{
        DeserializeSeed, Expected, IntoDeserializer, Unexpected, Visitor,
        value::{MapAccessDeserializer, MapDeserializer, SeqDeserializer},
    },
    ser::{SerializeMap, SerializeSeq},
};

struct Bytes<'a>(&'a [u8]);
impl Serialize for Bytes<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

const MAX_DEPTH: usize = 128;

/// Whether `value` is an `ArrayBuffer`, via a class-id check.
///
/// `rquickjs::ArrayBuffer::from_value` probes with `JS_GetArrayBuffer`, which
/// throws (allocating an `Error` with a stack trace) for every non-buffer, so
/// gate on this cheap check first.
fn is_array_buffer(value: &Value<'_>) -> bool {
    // SAFETY: `JS_IsArrayBuffer` only reads the class id of a live value.
    unsafe { rquickjs::qjs::JS_IsArrayBuffer(value.as_raw()) }
}

/// Whether `value` is any typed array, via a class-id check.
fn is_typed_array(value: &Value<'_>) -> bool {
    // SAFETY: `JS_GetTypedArrayType` only reads the class id of a live value.
    unsafe { rquickjs::qjs::JS_GetTypedArrayType(value.as_raw()) >= 0 }
}

pub fn array_buffer_from_value(value: Value<'_>) -> Option<rquickjs::ArrayBuffer<'_>> {
    if !is_array_buffer(&value) {
        return None;
    }
    let ctx = value.ctx().clone();
    let had_exception = ctx.has_exception();
    let buffer = rquickjs::ArrayBuffer::from_value(value);
    if buffer.is_none() && !had_exception && ctx.has_exception() {
        let _ = ctx.catch();
    }
    buffer
}

struct JsValue<'js>(Value<'js>);

impl<'js> JsValue<'js> {
    const fn new(val: Value<'js>) -> Self {
        Self(val)
    }

    fn deserialize_into<'de, D>(ctx: &Ctx<'js>, deserializer: D) -> Result<Value<'js>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        JsDeserializer(ctx.clone()).deserialize(deserializer)
    }
}

impl IntoDeserializer<'_> for JsValue<'_> {
    type Deserializer = Self;
    fn into_deserializer(self) -> Self::Deserializer {
        self
    }
}

impl JsValue<'_> {
    #[cold]
    fn invalid_type<E>(&self, exp: &dyn Expected) -> E
    where
        E: serde::de::Error,
    {
        let v = &self.0;
        let unexp = if v.is_object() {
            if v.is_array() {
                Unexpected::Seq
            } else {
                Unexpected::Map
            }
        } else if let Some(s) = v.as_string() {
            if let Ok(s) = s.to_string() {
                return serde::de::Error::invalid_type(Unexpected::Str(&s), exp);
            }
            Unexpected::Other("string")
        } else if let Some(b) = v.as_bool() {
            Unexpected::Bool(b)
        } else if v.is_null() || v.is_undefined() {
            Unexpected::Option
        } else if let Some(f) = v.as_float() {
            Unexpected::Float(f)
        } else if let Some(i) = v.as_int() {
            Unexpected::Signed(i64::from(i))
        } else {
            Unexpected::Other("non-serializable value")
        };
        serde::de::Error::invalid_type(unexp, exp)
    }
}

struct JsDeserializer<'js>(Ctx<'js>);

struct JsVisitor<'js>(Ctx<'js>);

impl<'de, 'js> Visitor<'de> for JsVisitor<'js> {
    type Value = Value<'js>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a type that can deserialize to a JS value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        v.into_js(&self.0)
            .map_err(|e| serde::de::Error::custom(e.to_string()))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        // If it fits in i32, use int; otherwise use float
        if let Ok(i) = i32::try_from(v) {
            i.into_js(&self.0)
                .map_err(|e| serde::de::Error::custom(e.to_string()))
        } else {
            #[expect(clippy::cast_precision_loss)]
            (v as f64)
                .into_js(&self.0)
                .map_err(|e| serde::de::Error::custom(e.to_string()))
        }
    }

    fn visit_i128<E>(self, v: i128) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        #[expect(clippy::cast_precision_loss)]
        self.visit_f64(v as f64)
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        if let Ok(i) = i32::try_from(v) {
            i.into_js(&self.0)
                .map_err(|e| serde::de::Error::custom(e.to_string()))
        } else {
            #[expect(clippy::cast_precision_loss)]
            (v as f64)
                .into_js(&self.0)
                .map_err(|e| serde::de::Error::custom(e.to_string()))
        }
    }

    fn visit_u128<E>(self, v: u128) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        #[expect(clippy::cast_precision_loss)]
        self.visit_f64(v as f64)
    }

    fn visit_f32<E>(self, v: f32) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        f64::from(v)
            .into_js(&self.0)
            .map_err(|e| serde::de::Error::custom(e.to_string()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        v.into_js(&self.0)
            .map_err(|e| serde::de::Error::custom(e.to_string()))
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        rquickjs::String::from_str(self.0.clone(), v)
            .map(rquickjs::String::into_value)
            .map_err(|e| serde::de::Error::custom(e.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.visit_str(&v)
    }

    fn visit_bytes<E>(self, v: &[u8]) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        rquickjs::ArrayBuffer::new(self.0.clone(), v.to_vec())
            .map(rquickjs::ArrayBuffer::into_value)
            .map_err(|e| serde::de::Error::custom(e.to_string()))
    }

    fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        rquickjs::ArrayBuffer::new(self.0.clone(), v)
            .map(rquickjs::ArrayBuffer::into_value)
            .map_err(|e| serde::de::Error::custom(e.to_string()))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(Value::new_null(self.0))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(Value::new_null(self.0))
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::SeqAccess<'de>,
    {
        let arr = rquickjs::Array::new(self.0.clone())
            .map_err(|e| serde::de::Error::custom(e.to_string()))?;
        let mut idx = 0usize;
        while let Some(val) = seq.next_element_seed(JsDeserializer(self.0.clone()))? {
            arr.set(idx, val)
                .map_err(|e| serde::de::Error::custom(e.to_string()))?;
            idx += 1;
        }
        Ok(arr.into_value())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        let obj = rquickjs::Object::new(self.0.clone())
            .map_err(|e| serde::de::Error::custom(e.to_string()))?;
        while let Some((key, val)) = map.next_entry_seed(
            JsKeyDeserializer(self.0.clone()),
            JsDeserializer(self.0.clone()),
        )? {
            match key {
                JsKey::Atom(key) => obj.set(key, val),
                JsKey::Value(key) => obj.set(key, val),
            }
            .map_err(|e| serde::de::Error::custom(e.to_string()))?;
        }
        Ok(obj.into_value())
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        JsValue::deserialize_into(&self.0, deserializer)
    }

    fn visit_newtype_struct<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        JsValue::deserialize_into(&self.0, deserializer)
    }
}

impl<'de, 'js> DeserializeSeed<'de> for JsDeserializer<'js> {
    type Value = Value<'js>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(JsVisitor(self.0))
    }
}

/// Decoded object key.
enum JsKey<'js> {
    /// ASCII string key interned directly as a property atom.
    Atom(rquickjs::Atom<'js>),
    /// Any other key, converted to a property key by `QuickJS`.
    Value(Value<'js>),
}

/// Map-key seed that interns ASCII string keys straight into atoms.
///
/// `JS_NewAtomLen` finds an existing atom without allocating, whereas the
/// generic path creates a temporary JS string per key and then interns it.
/// Non-ASCII keys keep the generic path: `QuickJS` atom lookup compares raw
/// bytes, so UTF-8 input could alias a different Latin-1 atom.
struct JsKeyDeserializer<'js>(Ctx<'js>);

impl<'de, 'js> DeserializeSeed<'de> for JsKeyDeserializer<'js> {
    type Value = JsKey<'js>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(JsKeyVisitor(self.0))
    }
}

struct JsKeyVisitor<'js>(Ctx<'js>);

macro_rules! forward_key_visit {
    ($($method:ident($ty:ty)),* $(,)?) => {
        $(
            fn $method<E>(self, v: $ty) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                JsVisitor(self.0).$method(v).map(JsKey::Value)
            }
        )*
    };
}

impl<'de, 'js> Visitor<'de> for JsKeyVisitor<'js> {
    type Value = JsKey<'js>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a type that can deserialize to a JS property key")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        if v.is_ascii() {
            rquickjs::Atom::from_str(self.0, v)
                .map(JsKey::Atom)
                .map_err(|e| serde::de::Error::custom(e.to_string()))
        } else {
            JsVisitor(self.0).visit_str(v).map(JsKey::Value)
        }
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.visit_str(&v)
    }

    forward_key_visit!(
        visit_bool(bool),
        visit_i64(i64),
        visit_i128(i128),
        visit_u64(u64),
        visit_u128(u128),
        visit_f32(f32),
        visit_f64(f64),
        visit_bytes(&[u8]),
        visit_byte_buf(Vec<u8>),
    );

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        JsVisitor(self.0).visit_unit().map(JsKey::Value)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        JsVisitor(self.0).visit_none().map(JsKey::Value)
    }

    fn visit_seq<A>(self, seq: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::SeqAccess<'de>,
    {
        JsVisitor(self.0).visit_seq(seq).map(JsKey::Value)
    }

    fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        JsVisitor(self.0).visit_map(map).map(JsKey::Value)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        JsVisitor(self.0).visit_some(deserializer).map(JsKey::Value)
    }

    fn visit_newtype_struct<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        JsVisitor(self.0)
            .visit_newtype_struct(deserializer)
            .map(JsKey::Value)
    }
}

impl Serialize for JsValue<'_> {
    #[expect(
        clippy::too_many_lines,
        reason = "the recursive serializer keeps JavaScript type dispatch in one place"
    )]
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        struct JsSerialize<'s>(Value<'s>, usize);
        impl<'s> JsSerialize<'s> {
            const fn child(&self, val: Value<'s>) -> Self {
                Self(val, self.1 - 1)
            }
        }
        impl serde::Serialize for JsSerialize<'_> {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                if self.1 == 0 {
                    return Err(serde::ser::Error::custom(
                        "maximum serialization depth exceeded, possible circular reference",
                    ));
                }

                let v = &self.0;

                if v.is_null() || v.is_undefined() {
                    serializer.serialize_none()
                } else if let Some(b) = v.as_bool() {
                    serializer.serialize_bool(b)
                } else if let Some(i) = v.as_int() {
                    serializer.serialize_i32(i)
                } else if v.is_number() {
                    if let Some(f) = v.as_float() {
                        serializer.serialize_f64(f)
                    } else {
                        // as_number returns f64 for all numbers
                        serializer.serialize_f64(
                            v.as_number().ok_or_else(|| {
                                serde::ser::Error::custom("value is not a number")
                            })?,
                        )
                    }
                } else if let Some(s) = v.as_string() {
                    let s = s
                        .clone()
                        .to_cstring()
                        .and_then(rquickjs::CString::validate)
                        .map_err(serde::ser::Error::custom)?;
                    serializer.serialize_str(s.as_str())
                } else if v.is_object() && !v.is_array() {
                    // Check if it's an ArrayBuffer or typed array
                    if is_array_buffer(v) || is_typed_array(v) {
                        if let Some(buf) = array_buffer_from_value(v.clone())
                            && let Some(bytes) = unsafe { buf.as_bytes() }
                        {
                            return serializer.serialize_bytes(bytes);
                        }
                        macro_rules! typed {
                            ($ty:ty, $tag:expr) => {
                                if let Ok(array) =
                                    rquickjs::TypedArray::<$ty>::from_value(v.clone())
                                    && let Some(bytes) = unsafe { array.as_bytes() }
                                {
                                    return minicbor_serde::tag::Any::tagged(
                                        minicbor::data::Tag::new($tag),
                                        Bytes(bytes),
                                    )
                                    .serialize(serializer);
                                }
                            };
                        }
                        typed!(u8, 64);
                        typed!(i8, 73);
                        typed!(u16, 69);
                        typed!(i16, 77);
                        typed!(u32, 70);
                        typed!(i32, 78);
                        typed!(u64, 71);
                        typed!(i64, 79);
                        typed!(f32, 84);
                        typed!(f64, 85);
                    }
                    // Fall through to object serialization below
                    let obj = v
                        .as_object()
                        .ok_or_else(|| serde::ser::Error::custom("expected object"))?;
                    let props: Vec<(rquickjs::atom::Atom<'_>, Value<'_>)> = obj
                        .own_props(rquickjs::object::Filter::new().string().enum_only())
                        .flatten()
                        .collect();
                    let mut map = serializer.serialize_map(Some(props.len()))?;
                    for (key, val) in props {
                        let key_str: String = key.to_string().map_err(serde::ser::Error::custom)?;
                        map.serialize_entry(&key_str, &self.child(val))?;
                    }
                    map.end()
                } else if v.is_array() {
                    let arr = v
                        .as_array()
                        .ok_or_else(|| serde::ser::Error::custom("expected array"))?;
                    let len = arr.len();
                    let mut seq = serializer.serialize_seq(Some(len))?;
                    for i in 0..len {
                        let elem: Value<'_> = arr.get(i).map_err(serde::ser::Error::custom)?;
                        seq.serialize_element(&self.child(elem))?;
                    }
                    seq.end()
                } else {
                    Err(serde::ser::Error::custom(format!(
                        "non-serializable JS value type: {:?}",
                        v.type_of()
                    )))
                }
            }
        }
        JsSerialize(self.0.clone(), MAX_DEPTH).serialize(serializer)
    }
}

impl<'de> Deserializer<'de> for JsValue<'_> {
    type Error = serde::de::value::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        let v = &self.0;
        if v.is_null() || v.is_undefined() {
            visitor.visit_unit()
        } else if let Some(b) = v.as_bool() {
            visitor.visit_bool(b)
        } else if let Some(i) = v.as_int() {
            visitor.visit_i64(i64::from(i))
        } else if v.is_number() {
            let f = v
                .as_number()
                .ok_or_else(|| serde::de::Error::custom("expected number"))?;
            visitor.visit_f64(f)
        } else if let Some(s) = v.as_string() {
            let s = s.to_string().map_err(serde::de::Error::custom)?;
            visitor.visit_string(s)
        } else if v.is_array() {
            self.deserialize_seq(visitor)
        } else if v.is_object() {
            // Check ArrayBuffer first
            if let Some(buf) = array_buffer_from_value(v.clone())
                && let Some(bytes) = unsafe { buf.as_bytes() }
            {
                return visitor.visit_bytes(bytes);
            }
            if is_typed_array(v)
                && let Ok(ta) = rquickjs::TypedArray::<u8>::from_value(v.clone())
                && let Some(bytes) = unsafe { ta.as_bytes() }
            {
                return visitor.visit_bytes(bytes);
            }
            self.deserialize_map(visitor)
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Some(b) = self.0.as_bool() {
            visitor.visit_bool(b)
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_any(visitor)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if self.0.is_null() || self.0.is_undefined() {
            visitor.visit_unit()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if self.0.is_null() || self.0.is_undefined() {
            visitor.visit_unit()
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_unit_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Some(arr) = self.0.as_array() {
            let items = (0..arr.len()).map(|i| {
                JsValue::new(
                    arr.get::<Value<'_>>(i)
                        .unwrap_or_else(|_| Value::new_null(arr.ctx().clone())),
                )
            });
            let mut deserializer = SeqDeserializer::new(items);
            let seq = visitor.visit_seq(&mut deserializer)?;
            deserializer.end()?;
            Ok(seq)
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_tuple<V>(self, _len: usize, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Some(obj) = self.0.as_object() {
            let entries: Vec<(JsValue<'_>, JsValue<'_>)> = obj
                .own_props::<Value<'_>, Value<'_>>(
                    rquickjs::object::Filter::new().string().enum_only(),
                )
                .flatten()
                .map(|(k, v)| (JsValue::new(k), JsValue::new(v)))
                .collect();
            let mut map = MapDeserializer::new(entries.into_iter());
            let o = visitor.visit_map(&mut map)?;
            map.end()?;
            Ok(o)
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_struct<V>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        let v = &self.0;
        if let Some(s) = v.as_string() {
            let s = s.to_string().map_err(serde::de::Error::custom)?;
            visitor.visit_enum(s.into_deserializer())
        } else if v.is_object() {
            let obj = v
                .as_object()
                .ok_or_else(|| serde::de::Error::custom("expected object"))?;
            let entries: Vec<(JsValue<'_>, JsValue<'_>)> = obj
                .own_props::<Value<'_>, Value<'_>>(
                    rquickjs::object::Filter::new().string().enum_only(),
                )
                .flatten()
                .map(|(k, v)| (JsValue::new(k), JsValue::new(v)))
                .collect();
            let map = MapDeserializer::new(entries.into_iter());
            let o = visitor.visit_enum(MapAccessDeserializer::new(map))?;
            Ok(o)
        } else {
            Err(self.invalid_type(&visitor))
        }
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_string(visitor)
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        drop(self);
        visitor.visit_unit()
    }
}

pub fn js_to_cbor(val: Value<'_>) -> Result<Vec<u8>, String> {
    let mut serializer = minicbor_serde::Serializer::new(vec![]);
    JsValue::new(val)
        .serialize(serializer.serialize_unit_as_null(true))
        .map_err(|e| e.to_string())?;
    Ok(serializer.into_encoder().into_writer())
}

pub fn js_to_cbor_emit<F>(
    val: Value<'_>,
    emit_type: crate::wasm::isola::script::host::EmitType,
    mut emit_fn: F,
) -> Result<(), String>
where
    F: FnMut(crate::wasm::isola::script::host::EmitType, &[u8]),
{
    let mut writer = CallbackWriter::new(&mut emit_fn, emit_type);
    {
        let mut serializer = minicbor_serde::Serializer::new(&mut writer);
        JsValue::new(val)
            .serialize(serializer.serialize_unit_as_null(true))
            .map_err(|e| e.to_string())?;
    }
    writer.finish();
    Ok(())
}

pub fn cbor_to_js<'js>(ctx: &Ctx<'js>, cbor: &[u8]) -> Result<Value<'js>, String> {
    let mut decoder = minicbor::Decoder::new(cbor);
    if decoder.datatype().map_err(|e| e.to_string())? == minicbor::data::Type::Tag {
        let tag = decoder.tag().map_err(|e| e.to_string())?.as_u64();
        let bytes = decoder.bytes().map_err(|e| e.to_string())?;
        macro_rules! array {
            ($ty:ty, $width:expr, $little:expr) => {{
                if bytes.len() % $width != 0 {
                    return Err("typed array byte length is invalid".into());
                }
                let values = bytes
                    .chunks_exact($width)
                    .map(|b| {
                        let a: [u8; $width] = b.try_into().expect("chunk width");
                        if $little {
                            <$ty>::from_le_bytes(a)
                        } else {
                            <$ty>::from_be_bytes(a)
                        }
                    })
                    .collect::<Vec<_>>();
                return rquickjs::TypedArray::<$ty>::new(ctx.clone(), values)
                    .map(rquickjs::TypedArray::into_value)
                    .map_err(|e| e.to_string());
            }};
        }
        match tag {
            64 | 72 => {
                return rquickjs::TypedArray::<u8>::new(ctx.clone(), bytes.to_vec())
                    .map(rquickjs::TypedArray::into_value)
                    .map_err(|e| e.to_string());
            }
            73 => {
                return rquickjs::TypedArray::<i8>::new(
                    ctx.clone(),
                    bytes.iter().map(|v| v.cast_signed()).collect::<Vec<_>>(),
                )
                .map(rquickjs::TypedArray::into_value)
                .map_err(|e| e.to_string());
            }
            65 => array!(u16, 2, false),
            69 => array!(u16, 2, true),
            74 => array!(i16, 2, false),
            77 => array!(i16, 2, true),
            66 => array!(u32, 4, false),
            70 => array!(u32, 4, true),
            75 => array!(i32, 4, false),
            78 => array!(i32, 4, true),
            67 => array!(u64, 8, false),
            71 => array!(u64, 8, true),
            76 => array!(i64, 8, false),
            79 => array!(i64, 8, true),
            81 => array!(f32, 4, false),
            84 => array!(f32, 4, true),
            82 => array!(f64, 8, false),
            85 => array!(f64, 8, true),
            _ => return Err(format!("unsupported CBOR typed array tag {tag}")),
        }
    }
    let mut deserializer = minicbor_serde::Deserializer::new(cbor);
    JsValue::deserialize_into(ctx, &mut deserializer).map_err(|e| e.to_string())
}

pub fn js_to_json(val: Value<'_>) -> Result<String, String> {
    let mut o = vec![];
    JsValue::new(val)
        .serialize(&mut serde_json::Serializer::new(&mut o))
        .map_err(|e| e.to_string())?;
    String::from_utf8(o).map_err(|e| e.to_string())
}

pub fn json_to_js<'js>(ctx: &Ctx<'js>, json: &str) -> Result<Value<'js>, String> {
    let mut de = serde_json::Deserializer::from_str(json);
    JsValue::deserialize_into(ctx, &mut de).map_err(|e| e.to_string())
}

pub fn js_to_yaml(val: Value<'_>) -> Result<String, String> {
    let mut o = vec![];
    JsValue::new(val)
        .serialize(&mut serde_yaml::Serializer::new(&mut o))
        .map_err(|e| e.to_string())?;
    String::from_utf8(o).map_err(|e| e.to_string())
}

pub fn yaml_to_js<'js>(ctx: &Ctx<'js>, yaml: &str) -> Result<Value<'js>, String> {
    let deserializer = serde_yaml::Deserializer::from_str(yaml);
    JsValue::deserialize_into(ctx, deserializer).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cbor_text_requires_utf8() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            let value = ctx.eval(r#""a\u0000\u{1f600}""#).unwrap();
            let encoded = js_to_cbor(value).unwrap();
            assert_eq!(minicbor::Decoder::new(&encoded).str().unwrap(), "a\0😀");

            let lone_surrogate = ctx.eval(r#""\ud800""#).unwrap();
            assert!(js_to_cbor(lone_surrogate).is_err());
        });
    }

    #[test]
    fn float32_uses_rfc_8746_little_endian_tag() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            let value: Value<'_> = ctx.eval("new Float32Array([1.5, -2.25])").unwrap();
            let encoded = js_to_cbor(value).unwrap();
            let mut decoder = minicbor::Decoder::new(&encoded);
            assert_eq!(decoder.tag().unwrap().as_u64(), 84);
            assert_eq!(decoder.bytes().unwrap(), &[0, 0, 192, 63, 0, 0, 16, 192]);

            let roundtrip = cbor_to_js(&ctx, &encoded).unwrap();
            let array = rquickjs::TypedArray::<f32>::from_value(roundtrip).unwrap();
            assert_eq!(
                unsafe { array.as_bytes().unwrap() },
                &[0, 0, 192, 63, 0, 0, 16, 192]
            );
        });
    }

    #[test]
    fn failed_js_to_cbor_emit_does_not_finalize() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            let value: Value<'_> = ctx
                .eval(r#"["x".repeat(128 * 1024), Symbol("unsupported")]"#)
                .unwrap();
            let mut emissions = Vec::new();
            let result = js_to_cbor_emit(
                value,
                crate::wasm::isola::script::host::EmitType::End,
                |emit_type, bytes| emissions.push((emit_type, bytes.to_vec())),
            );

            assert!(result.is_err());
            assert!(!emissions.is_empty(), "expected at least one full chunk");
            assert_eq!(
                emissions.last(),
                Some(&(
                    crate::wasm::isola::script::host::EmitType::Abort,
                    Vec::new()
                ))
            );
            assert!(
                emissions[..emissions.len() - 1]
                    .iter()
                    .all(|(emit_type, _)| {
                        *emit_type == crate::wasm::isola::script::host::EmitType::Continuation
                    })
            );
        });
    }
}
