//! Optional typed network event declarations parsed from `resource.toml` (`[events]` / `[[events]]`).
//!
//! Resources that omit `[events]` / `[[events]]` remain 100% compatible with AmericasM's
//! untyped `RegisterNetEvent` / `TriggerServerEvent` / `TriggerClientEvent` flow.
//! Resources that declare typed events gain:
//! - Named, typed arguments with required/optional semantics and recursive container schemas
//! - Direction enforcement (`c2s`, `s2c`, `bidirectional`)
//! - Explicit event versioning (`version` and `min_version`)
//! - Per-event payload byte limits, collection length limits, and nesting depth caps
//! - Optional ACE permission metadata that complements (never replaces) server-side authorization

use std::collections::HashSet;
use std::fmt;

use crate::ResourceError;

/// Maximum typed event declarations permitted in a single `resource.toml`.
pub const MAX_TYPED_EVENTS_PER_RESOURCE: usize = 64;

/// Maximum top-level arguments or object fields permitted in one typed event or nested object.
pub const MAX_TYPED_EVENT_FIELDS: usize = 32;

/// Maximum UTF-8 byte length of a typed event name.
pub const MAX_TYPED_EVENT_NAME_LEN: usize = 96;

/// Maximum UTF-8 byte length of a typed event field/argument name.
pub const MAX_TYPED_FIELD_NAME_LEN: usize = 64;

/// Maximum schema nesting depth for `array<...>`, `map<...>`, and nested `object` definitions.
pub const MAX_TYPED_SCHEMA_DEPTH: usize = 8;

/// Maximum distinct allowed values in a string `enum` field.
pub const MAX_TYPED_ENUM_VALUES: usize = 64;

/// Default maximum serialized payload size per typed event (16 KiB).
pub const DEFAULT_TYPED_EVENT_MAX_PAYLOAD_BYTES: usize = 16 * 1024;

/// Hard ceiling for `max_payload_bytes` (aligned with `americasm_scripting::MAX_EVENT_PAYLOAD_BYTES`).
pub const HARD_TYPED_EVENT_MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// Default maximum element/entry count for arrays and maps inside a typed event.
pub const DEFAULT_TYPED_EVENT_MAX_COLLECTION_LEN: usize = 128;

/// Hard ceiling for `max_collection_len`.
pub const HARD_TYPED_EVENT_MAX_COLLECTION_LEN: usize = 1_024;

/// Default maximum string length when an event field omits an explicit `max_len`.
pub const DEFAULT_TYPED_STRING_MAX_LEN: usize = 4_096;

/// Default maximum map key length when a `map<T>` field omits `max_key_len`.
pub const DEFAULT_TYPED_MAP_KEY_MAX_LEN: usize = 64;

/// Reserved system event prefixes forbidden for custom typed events.
pub const RESERVED_TYPED_EVENT_PREFIXES: [&str; 2] = ["__am:", "__americasm:"];

/// Finite `f64` wrapper implementing total [`Eq`] (normalizing `-0.0` to `0.0`).
#[derive(Copy, Clone, Debug)]
pub struct FiniteF64(f64);

impl FiniteF64 {
    /// Constructs a [`FiniteF64`] if `value` is finite (`!NaN && !Inf`).
    pub fn new(value: f64) -> Option<Self> {
        if !value.is_finite() {
            return None;
        }
        let normalized = if value == 0.0 { 0.0 } else { value };
        Some(Self(normalized))
    }

    /// Returns the underlying finite `f64`.
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl PartialEq for FiniteF64 {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for FiniteF64 {}

impl fmt::Display for FiniteF64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Permitted network transmission direction for a typed event.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum EventDirection {
    /// Client -> Server (`TriggerServerEvent`).
    #[default]
    C2S,
    /// Server -> Client (`TriggerClientEvent`).
    S2C,
    /// Allowed in both `c2s` and `s2c` directions.
    Bidirectional,
}

impl EventDirection {
    pub fn parse(raw: &str) -> Result<Self, ResourceError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "c2s" | "client_to_server" | "client->server" | "server" => Ok(Self::C2S),
            "s2c" | "server_to_client" | "server->client" | "client" => Ok(Self::S2C),
            "bidirectional" | "both" | "duplex" => Ok(Self::Bidirectional),
            other => Err(ResourceError::InvalidManifest(format!(
                "invalid event direction '{other}' (expected 'c2s', 's2c', or 'bidirectional')"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::C2S => "c2s",
            Self::S2C => "s2c",
            Self::Bidirectional => "bidirectional",
        }
    }

    pub const fn allows_c2s(self) -> bool {
        matches!(self, Self::C2S | Self::Bidirectional)
    }

    pub const fn allows_s2c(self) -> bool {
        matches!(self, Self::S2C | Self::Bidirectional)
    }
}

impl fmt::Display for EventDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Recursive field type schema for typed event arguments and nested structures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventFieldType {
    Bool,
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    Float {
        min: Option<FiniteF64>,
        max: Option<FiniteF64>,
    },
    String {
        min_len: Option<usize>,
        max_len: Option<usize>,
        ascii_only: bool,
    },
    Bytes {
        min_len: Option<usize>,
        max_len: Option<usize>,
    },
    Enum(Vec<String>),
    Vec3,
    PlayerId,
    EntityId,
    Array {
        item: Box<EventFieldType>,
        min_items: Option<usize>,
        max_items: Option<usize>,
    },
    Map {
        value: Box<EventFieldType>,
        max_entries: Option<usize>,
        max_key_len: Option<usize>,
    },
    Object {
        fields: Vec<EventFieldSpec>,
        allow_extra_fields: bool,
    },
    Any,
}

impl EventFieldType {
    /// Human-readable canonical type name used in diagnostics and documentation.
    pub fn describe(&self) -> String {
        match self {
            Self::Bool => "bool".to_owned(),
            Self::Int { min, max } => match (min, max) {
                (Some(lo), Some(hi)) => format!("int({lo}..={hi})"),
                (Some(lo), None) => format!("int(>={lo})"),
                (None, Some(hi)) => format!("int(<={hi})"),
                (None, None) => "int".to_owned(),
            },
            Self::Float { min, max } => match (min, max) {
                (Some(lo), Some(hi)) => format!("float({lo}..={hi})"),
                (Some(lo), None) => format!("float(>={lo})"),
                (None, Some(hi)) => format!("float(<={hi})"),
                (None, None) => "float".to_owned(),
            },
            Self::String {
                min_len,
                max_len,
                ascii_only,
            } => {
                let base = if *ascii_only {
                    "ascii_string"
                } else {
                    "string"
                };
                match (min_len, max_len) {
                    (Some(lo), Some(hi)) => format!("{base}(len {lo}..={hi})"),
                    (Some(lo), None) => format!("{base}(len >={lo})"),
                    (None, Some(hi)) => format!("{base}(len <={hi})"),
                    (None, None) => base.to_owned(),
                }
            }
            Self::Bytes { min_len, max_len } => match (min_len, max_len) {
                (Some(lo), Some(hi)) => format!("bytes({lo}..={hi})"),
                (Some(lo), None) => format!("bytes(>={lo})"),
                (None, Some(hi)) => format!("bytes(<={hi})"),
                (None, None) => "bytes".to_owned(),
            },
            Self::Enum(vals) => format!("enum({})", vals.join("|")),
            Self::Vec3 => "vec3".to_owned(),
            Self::PlayerId => "player_id".to_owned(),
            Self::EntityId => "entity_id".to_owned(),
            Self::Array { item, .. } => format!("array<{}>", item.describe()),
            Self::Map { value, .. } => format!("map<{}>", value.describe()),
            Self::Object { .. } => "object".to_owned(),
            Self::Any => "any".to_owned(),
        }
    }

    /// Validates structural soundness and depth caps of this field type.
    pub fn validate(&self, depth: usize, max_collection_len: usize) -> Result<(), ResourceError> {
        if depth > MAX_TYPED_SCHEMA_DEPTH {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event field schema nesting exceeds maximum depth {MAX_TYPED_SCHEMA_DEPTH}"
            )));
        }
        match self {
            Self::Int {
                min: Some(lo),
                max: Some(hi),
            } if lo > hi => {
                return Err(ResourceError::InvalidManifest(format!(
                    "typed event int constraint min ({lo}) > max ({hi})"
                )));
            }
            Self::Float {
                min: Some(lo),
                max: Some(hi),
            } if lo.get() > hi.get() => {
                return Err(ResourceError::InvalidManifest(format!(
                    "typed event float constraint min ({lo}) > max ({hi})"
                )));
            }
            Self::String {
                min_len, max_len, ..
            } => {
                if let (Some(lo), Some(hi)) = (min_len, max_len)
                    && lo > hi
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event string constraint min_len ({lo}) > max_len ({hi})"
                    )));
                }
                if let Some(hi) = max_len
                    && *hi > HARD_TYPED_EVENT_MAX_PAYLOAD_BYTES
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event string max_len ({hi}) exceeds hard payload limit ({HARD_TYPED_EVENT_MAX_PAYLOAD_BYTES})"
                    )));
                }
            }
            Self::Bytes { min_len, max_len } => {
                if let (Some(lo), Some(hi)) = (min_len, max_len)
                    && lo > hi
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event bytes constraint min_len ({lo}) > max_len ({hi})"
                    )));
                }
                if let Some(hi) = max_len
                    && *hi > HARD_TYPED_EVENT_MAX_PAYLOAD_BYTES
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event bytes max_len ({hi}) exceeds hard payload limit ({HARD_TYPED_EVENT_MAX_PAYLOAD_BYTES})"
                    )));
                }
            }
            Self::Enum(values) => {
                if values.is_empty() || values.len() > MAX_TYPED_ENUM_VALUES {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event enum must have 1..={MAX_TYPED_ENUM_VALUES} allowed values"
                    )));
                }
                let mut seen = HashSet::with_capacity(values.len());
                for v in values {
                    if v.is_empty() || v.len() > 128 {
                        return Err(ResourceError::InvalidManifest(format!(
                            "typed event enum value '{v}' must be 1..=128 bytes"
                        )));
                    }
                    if !seen.insert(v.as_str()) {
                        return Err(ResourceError::InvalidManifest(format!(
                            "duplicate enum value '{v}' in typed event schema"
                        )));
                    }
                }
            }
            Self::Array {
                item,
                min_items,
                max_items,
            } => {
                if let (Some(lo), Some(hi)) = (min_items, max_items)
                    && lo > hi
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event array min_items ({lo}) > max_items ({hi})"
                    )));
                }
                if let Some(hi) = max_items
                    && *hi > HARD_TYPED_EVENT_MAX_COLLECTION_LEN
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event array max_items ({hi}) exceeds hard cap ({HARD_TYPED_EVENT_MAX_COLLECTION_LEN})"
                    )));
                }
                if let Some(lo) = min_items
                    && *lo > max_collection_len
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event array min_items ({lo}) exceeds event max_collection_len ({max_collection_len})"
                    )));
                }
                item.validate(depth + 1, max_collection_len)?;
            }
            Self::Map {
                value,
                max_entries,
                max_key_len,
            } => {
                if let Some(hi) = max_entries
                    && *hi > HARD_TYPED_EVENT_MAX_COLLECTION_LEN
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event map max_entries ({hi}) exceeds hard cap ({HARD_TYPED_EVENT_MAX_COLLECTION_LEN})"
                    )));
                }
                if let Some(kl) = max_key_len
                    && (*kl == 0 || *kl > 256)
                {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event map max_key_len ({kl}) must be 1..=256"
                    )));
                }
                value.validate(depth + 1, max_collection_len)?;
            }
            Self::Object { fields, .. } => {
                if fields.len() > MAX_TYPED_EVENT_FIELDS {
                    return Err(ResourceError::InvalidManifest(format!(
                        "typed event object has {} fields (max {MAX_TYPED_EVENT_FIELDS})",
                        fields.len()
                    )));
                }
                let mut seen = HashSet::with_capacity(fields.len());
                for field in fields {
                    validate_field_name(&field.name)?;
                    if !seen.insert(field.name.as_str()) {
                        return Err(ResourceError::InvalidManifest(format!(
                            "duplicate object field '{}' in typed event schema",
                            field.name
                        )));
                    }
                    field.field_type.validate(depth + 1, max_collection_len)?;
                }
            }
            Self::Bool
            | Self::Int { .. }
            | Self::Float { .. }
            | Self::Vec3
            | Self::PlayerId
            | Self::EntityId
            | Self::Any => {}
        }
        Ok(())
    }
}

/// Named, typed argument or nested object field inside a [`TypedEventSpec`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventFieldSpec {
    pub name: String,
    pub field_type: EventFieldType,
    pub required: bool,
    pub description: String,
}

impl EventFieldSpec {
    pub fn required(name: impl Into<String>, field_type: EventFieldType) -> Self {
        Self {
            name: name.into(),
            field_type,
            required: true,
            description: String::new(),
        }
    }

    pub fn optional(name: impl Into<String>, field_type: EventFieldType) -> Self {
        Self {
            name: name.into(),
            field_type,
            required: false,
            description: String::new(),
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
}

/// Complete schema declaration for a single typed network event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TypedEventSpec {
    pub name: String,
    pub direction: EventDirection,
    pub version: u32,
    pub min_version: u32,
    pub require_version_envelope: bool,
    pub max_payload_bytes: usize,
    pub max_collection_len: usize,
    pub max_depth: usize,
    pub allow_extra_fields: bool,
    pub require_permission: Option<String>,
    pub description: String,
    pub args: Vec<EventFieldSpec>,
}

impl Default for TypedEventSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            direction: EventDirection::C2S,
            version: 1,
            min_version: 1,
            require_version_envelope: false,
            max_payload_bytes: DEFAULT_TYPED_EVENT_MAX_PAYLOAD_BYTES,
            max_collection_len: DEFAULT_TYPED_EVENT_MAX_COLLECTION_LEN,
            max_depth: MAX_TYPED_SCHEMA_DEPTH,
            allow_extra_fields: false,
            require_permission: None,
            description: String::new(),
            args: Vec::new(),
        }
    }
}

impl TypedEventSpec {
    /// Validates this event specification (name, version range, limits, fields).
    pub fn validate(&self) -> Result<(), ResourceError> {
        validate_typed_event_name(&self.name)?;
        if self.version == 0 || self.version > u32::from(u16::MAX) {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event '{}' version {} must be in 1..={}",
                self.name,
                self.version,
                u16::MAX
            )));
        }
        if self.min_version == 0 || self.min_version > self.version {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event '{}' min_version ({}) must be in 1..={}",
                self.name, self.min_version, self.version
            )));
        }
        if self.max_payload_bytes == 0
            || self.max_payload_bytes > HARD_TYPED_EVENT_MAX_PAYLOAD_BYTES
        {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event '{}' max_payload_bytes ({}) must be in 1..={HARD_TYPED_EVENT_MAX_PAYLOAD_BYTES}",
                self.name, self.max_payload_bytes
            )));
        }
        if self.max_collection_len == 0
            || self.max_collection_len > HARD_TYPED_EVENT_MAX_COLLECTION_LEN
        {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event '{}' max_collection_len ({}) must be in 1..={HARD_TYPED_EVENT_MAX_COLLECTION_LEN}",
                self.name, self.max_collection_len
            )));
        }
        if self.max_depth == 0 || self.max_depth > MAX_TYPED_SCHEMA_DEPTH * 2 {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event '{}' max_depth ({}) must be in 1..={}",
                self.name,
                self.max_depth,
                MAX_TYPED_SCHEMA_DEPTH * 2
            )));
        }
        if let Some(perm) = &self.require_permission
            && (perm.is_empty()
                || perm.len() > 96
                || !perm
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':')))
        {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event '{}' has invalid require_permission '{perm}'",
                self.name
            )));
        }
        if self.args.len() > MAX_TYPED_EVENT_FIELDS {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event '{}' declares {} args (max {MAX_TYPED_EVENT_FIELDS})",
                self.name,
                self.args.len()
            )));
        }
        let mut seen_args = HashSet::with_capacity(self.args.len());
        for arg in &self.args {
            validate_field_name(&arg.name)?;
            if !seen_args.insert(arg.name.as_str()) {
                return Err(ResourceError::InvalidManifest(format!(
                    "typed event '{}' declares duplicate arg '{}'",
                    self.name, arg.name
                )));
            }
            arg.field_type.validate(0, self.max_collection_len)?;
        }
        Ok(())
    }
}

/// `[events]` / `[[events]]` typed network event manifest section.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TypedEventsManifest {
    /// Optional resource-level flag indicating the resource expects all its net events to be typed.
    pub strict: bool,
    /// Declared typed network events owned by this resource.
    pub events: Vec<TypedEventSpec>,
}

impl TypedEventsManifest {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&TypedEventSpec> {
        self.events.iter().find(|e| e.name == name)
    }

    pub fn validate(&self) -> Result<(), ResourceError> {
        if self.events.len() > MAX_TYPED_EVENTS_PER_RESOURCE {
            return Err(ResourceError::InvalidManifest(format!(
                "resource declares {} typed events (max {MAX_TYPED_EVENTS_PER_RESOURCE})",
                self.events.len()
            )));
        }
        let mut seen = HashSet::with_capacity(self.events.len());
        for ev in &self.events {
            ev.validate()?;
            if !seen.insert(ev.name.as_str()) {
                return Err(ResourceError::InvalidManifest(format!(
                    "duplicate typed event declaration '{}'",
                    ev.name
                )));
            }
        }
        Ok(())
    }
}

/// Validates a custom typed event name (non-empty, safe ASCII, rejects reserved `__am:` prefixes).
pub fn validate_typed_event_name(name: &str) -> Result<(), ResourceError> {
    if name.is_empty() || name.len() > MAX_TYPED_EVENT_NAME_LEN {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event name '{name}' must be 1..={MAX_TYPED_EVENT_NAME_LEN} bytes"
        )));
    }
    let lower = name.to_ascii_lowercase();
    for prefix in RESERVED_TYPED_EVENT_PREFIXES {
        if lower.starts_with(prefix) {
            return Err(ResourceError::InvalidManifest(format!(
                "typed event name '{name}' cannot use reserved system prefix '{prefix}'"
            )));
        }
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-' | b'.' | b'/'))
    {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event name '{name}' contains invalid characters (allowed: A-Z, a-z, 0-9, ':', '_', '-', '.', '/')"
        )));
    }
    Ok(())
}

/// Validates a typed event argument/field identifier (rejects `__` reserved envelope prefix).
pub fn validate_field_name(name: &str) -> Result<(), ResourceError> {
    if name.is_empty() || name.len() > MAX_TYPED_FIELD_NAME_LEN {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event field name '{name}' must be 1..={MAX_TYPED_FIELD_NAME_LEN} bytes"
        )));
    }
    if name.starts_with("__") {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event field name '{name}' cannot start with reserved prefix '__'"
        )));
    }
    let bytes = name.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event field name '{name}' must start with an ASCII letter or '_'"
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event field name '{name}' must contain only ASCII letters, digits, or '_'"
        )));
    }
    Ok(())
}

/// Mutable draft used while parsing a `[[events]]` table-of-tables block in `resource.toml`.
#[derive(Clone, Debug)]
pub(crate) struct TypedEventDraft {
    spec: TypedEventSpec,
    has_min_version: bool,
}

impl TypedEventDraft {
    pub(crate) fn new() -> Self {
        Self {
            spec: TypedEventSpec::default(),
            has_min_version: false,
        }
    }

    pub(crate) fn apply_kv(&mut self, key: &str, val: &str) -> Result<(), ResourceError> {
        apply_event_kv(&mut self.spec, &mut self.has_min_version, key, val)
    }

    pub(crate) fn finish(mut self) -> Result<TypedEventSpec, ResourceError> {
        if !self.has_min_version {
            self.spec.min_version = self.spec.version;
        }
        self.spec.validate()?;
        Ok(self.spec)
    }
}

/// Parses an array of inline typed event tables (used for `[events] c2s = [...]`, `s2c = [...]`, etc.).
pub(crate) fn parse_typed_event_array(
    val: &str,
    default_direction: Option<EventDirection>,
) -> Result<Vec<TypedEventSpec>, ResourceError> {
    let trimmed = val.trim();
    let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Err(ResourceError::InvalidManifest(format!(
            "expected typed event array [...], got '{trimmed}'"
        )));
    };
    let mut out = Vec::new();
    for piece in split_top_level_comma(inner) {
        out.push(parse_typed_event_inline_table(piece, default_direction)?);
    }
    Ok(out)
}

fn parse_typed_event_inline_table(
    piece: &str,
    default_direction: Option<EventDirection>,
) -> Result<TypedEventSpec, ResourceError> {
    let trimmed = piece.trim();
    let Some(body) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(ResourceError::InvalidManifest(format!(
            "expected inline table {{ ... }} in [events], got '{trimmed}'"
        )));
    };
    let mut spec = TypedEventSpec::default();
    if let Some(dir) = default_direction {
        spec.direction = dir;
    }
    let mut has_min_version = false;
    for entry in split_top_level_comma(body) {
        let Some((k, v)) = entry.split_once('=') else {
            return Err(ResourceError::InvalidManifest(format!(
                "invalid inline table entry '{entry}' in [events]"
            )));
        };
        apply_event_kv(&mut spec, &mut has_min_version, k.trim(), v.trim())?;
    }
    if !has_min_version {
        spec.min_version = spec.version;
    }
    spec.validate()?;
    Ok(spec)
}

fn apply_event_kv(
    spec: &mut TypedEventSpec,
    has_min_version: &mut bool,
    key: &str,
    val: &str,
) -> Result<(), ResourceError> {
    match key.to_ascii_lowercase().as_str() {
        "name" => spec.name = parse_toml_string(val)?,
        "direction" => spec.direction = EventDirection::parse(&parse_toml_string(val)?)?,
        "version" => spec.version = parse_toml_u32(val)?,
        "min_version" => {
            spec.min_version = parse_toml_u32(val)?;
            *has_min_version = true;
        }
        "require_version_envelope" => spec.require_version_envelope = parse_toml_bool(val)?,
        "max_payload_bytes" => spec.max_payload_bytes = parse_toml_usize(val)?,
        "max_collection_len" => spec.max_collection_len = parse_toml_usize(val)?,
        "max_depth" => spec.max_depth = parse_toml_usize(val)?,
        "allow_extra_fields" => spec.allow_extra_fields = parse_toml_bool(val)?,
        "require_permission" => {
            let s = parse_toml_string(val)?;
            spec.require_permission = if s.is_empty() { None } else { Some(s) };
        }
        "description" | "summary" => spec.description = parse_toml_string(val)?,
        "args" | "fields" => spec.args = parse_event_field_array(val, 0)?,
        other => {
            return Err(ResourceError::InvalidManifest(format!(
                "unknown key '{other}' in typed event declaration"
            )));
        }
    }
    Ok(())
}

fn parse_event_field_array(val: &str, depth: usize) -> Result<Vec<EventFieldSpec>, ResourceError> {
    if depth > MAX_TYPED_SCHEMA_DEPTH {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event field schema nesting exceeds maximum depth {MAX_TYPED_SCHEMA_DEPTH}"
        )));
    }
    let trimmed = val.trim();
    let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Err(ResourceError::InvalidManifest(format!(
            "expected field array [...], got '{trimmed}'"
        )));
    };
    let mut out = Vec::new();
    for piece in split_top_level_comma(inner) {
        out.push(parse_event_field_inline_table(piece, depth)?);
    }
    Ok(out)
}

fn parse_event_field_inline_table(
    piece: &str,
    depth: usize,
) -> Result<EventFieldSpec, ResourceError> {
    let trimmed = piece.trim();
    let Some(body) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(ResourceError::InvalidManifest(format!(
            "expected inline field table {{ ... }}, got '{trimmed}'"
        )));
    };
    let mut name = String::new();
    let mut raw_type = String::new();
    let mut required = true;
    let mut description = String::new();
    let mut min_i64: Option<i64> = None;
    let mut max_i64: Option<i64> = None;
    let mut min_f64: Option<FiniteF64> = None;
    let mut max_f64: Option<FiniteF64> = None;
    let mut min_len: Option<usize> = None;
    let mut max_len: Option<usize> = None;
    let mut ascii_only = false;
    let mut min_items: Option<usize> = None;
    let mut max_items: Option<usize> = None;
    let mut item_max_len: Option<usize> = None;
    let mut max_entries: Option<usize> = None;
    let mut max_key_len: Option<usize> = None;
    let mut enum_values: Option<Vec<String>> = None;
    let mut nested_fields: Option<Vec<EventFieldSpec>> = None;
    let mut allow_extra_fields = false;

    for entry in split_top_level_comma(body) {
        let Some((k, v)) = entry.split_once('=') else {
            return Err(ResourceError::InvalidManifest(format!(
                "invalid field entry '{entry}' in typed event schema"
            )));
        };
        let key_lc = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key_lc.as_str() {
            "name" => name = parse_toml_string(val)?,
            "type" => raw_type = parse_toml_string(val)?,
            "required" => required = parse_toml_bool(val)?,
            "optional" => required = !parse_toml_bool(val)?,
            "description" | "summary" => description = parse_toml_string(val)?,
            "min" => {
                if let Ok(i) = parse_toml_i64(val) {
                    min_i64 = Some(i);
                    min_f64 = FiniteF64::new(i as f64);
                } else {
                    min_f64 = Some(parse_toml_finite_f64(val)?);
                }
            }
            "max" => {
                if let Ok(i) = parse_toml_i64(val) {
                    max_i64 = Some(i);
                    max_f64 = FiniteF64::new(i as f64);
                } else {
                    max_f64 = Some(parse_toml_finite_f64(val)?);
                }
            }
            "min_len" => min_len = Some(parse_toml_usize(val)?),
            "max_len" => max_len = Some(parse_toml_usize(val)?),
            "ascii_only" => ascii_only = parse_toml_bool(val)?,
            "min_items" => min_items = Some(parse_toml_usize(val)?),
            "max_items" => max_items = Some(parse_toml_usize(val)?),
            "item_max_len" => item_max_len = Some(parse_toml_usize(val)?),
            "max_entries" => max_entries = Some(parse_toml_usize(val)?),
            "max_key_len" => max_key_len = Some(parse_toml_usize(val)?),
            "values" | "enum" | "one_of" => enum_values = Some(parse_toml_string_array(val)?),
            "fields" => nested_fields = Some(parse_event_field_array(val, depth + 1)?),
            "allow_extra_fields" => allow_extra_fields = parse_toml_bool(val)?,
            other => {
                return Err(ResourceError::InvalidManifest(format!(
                    "unknown attribute '{other}' on typed event field '{name}'"
                )));
            }
        }
    }

    if name.is_empty() {
        return Err(ResourceError::InvalidManifest(
            "typed event field inline table missing 'name'".to_owned(),
        ));
    }
    if raw_type.is_empty() {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event field '{name}' missing 'type'"
        )));
    }

    let mut parsed_type = parse_type_expr(&raw_type, depth)?;
    // Apply field-level constraints to the parsed type.
    match &mut parsed_type {
        EventFieldType::Int { min, max } => {
            *min = min_i64;
            *max = max_i64;
        }
        EventFieldType::Float { min, max } => {
            *min = min_f64;
            *max = max_f64;
        }
        EventFieldType::String {
            min_len: ml,
            max_len: xl,
            ascii_only: ao,
        } => {
            if let Some(vals) = enum_values.take() {
                parsed_type = EventFieldType::Enum(vals);
            } else {
                *ml = min_len;
                *xl = max_len;
                *ao = ascii_only;
            }
        }
        EventFieldType::Bytes {
            min_len: ml,
            max_len: xl,
        } => {
            *ml = min_len;
            *xl = max_len;
        }
        EventFieldType::Enum(vals) => {
            if let Some(explicit) = enum_values.take() {
                *vals = explicit;
            }
        }
        EventFieldType::Array {
            item,
            min_items: mi,
            max_items: xi,
        } => {
            *mi = min_items;
            *xi = max_items;
            if let Some(iml) = item_max_len {
                match item.as_mut() {
                    EventFieldType::String { max_len, .. } => *max_len = Some(iml),
                    EventFieldType::Bytes { max_len, .. } => *max_len = Some(iml),
                    _ => {}
                }
            }
            if let Some(obj_fields) = nested_fields.take()
                && let EventFieldType::Object {
                    fields,
                    allow_extra_fields: aef,
                } = item.as_mut()
            {
                *fields = obj_fields;
                *aef = allow_extra_fields;
            }
        }
        EventFieldType::Map {
            value,
            max_entries: me,
            max_key_len: mkl,
        } => {
            *me = max_entries;
            *mkl = max_key_len;
            if let Some(iml) = item_max_len {
                match value.as_mut() {
                    EventFieldType::String { max_len, .. } => *max_len = Some(iml),
                    EventFieldType::Bytes { max_len, .. } => *max_len = Some(iml),
                    _ => {}
                }
            }
            if let Some(obj_fields) = nested_fields.take()
                && let EventFieldType::Object {
                    fields,
                    allow_extra_fields: aef,
                } = value.as_mut()
            {
                *fields = obj_fields;
                *aef = allow_extra_fields;
            }
        }
        EventFieldType::Object {
            fields,
            allow_extra_fields: aef,
        } => {
            if let Some(obj_fields) = nested_fields.take() {
                *fields = obj_fields;
            }
            *aef = allow_extra_fields;
        }
        EventFieldType::Bool
        | EventFieldType::Vec3
        | EventFieldType::PlayerId
        | EventFieldType::EntityId
        | EventFieldType::Any => {}
    }

    Ok(EventFieldSpec {
        name,
        field_type: parsed_type,
        required,
        description,
    })
}

/// Parses a type expression such as `"string"`, `"int"`, `"array<string>"`, `"map<float>"`, `"object"`.
pub fn parse_type_expr(raw: &str, depth: usize) -> Result<EventFieldType, ResourceError> {
    if depth > MAX_TYPED_SCHEMA_DEPTH {
        return Err(ResourceError::InvalidManifest(format!(
            "typed event type expression '{raw}' exceeds max depth {MAX_TYPED_SCHEMA_DEPTH}"
        )));
    }
    let t = raw.trim();
    let lower = t.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("array<")
        .and_then(|s| s.strip_suffix('>'))
    {
        let orig_inner = &t[6..t.len() - 1];
        let _ = inner;
        let elem = parse_type_expr(orig_inner, depth + 1)?;
        return Ok(EventFieldType::Array {
            item: Box::new(elem),
            min_items: None,
            max_items: None,
        });
    }
    if let Some(inner) = lower.strip_prefix("map<").and_then(|s| s.strip_suffix('>')) {
        let orig_inner = &t[4..t.len() - 1];
        let _ = inner;
        let val_ty = parse_type_expr(orig_inner, depth + 1)?;
        return Ok(EventFieldType::Map {
            value: Box::new(val_ty),
            max_entries: None,
            max_key_len: None,
        });
    }
    match lower.as_str() {
        "bool" | "boolean" => Ok(EventFieldType::Bool),
        "int" | "integer" | "i64" => Ok(EventFieldType::Int {
            min: None,
            max: None,
        }),
        "float" | "number" | "f64" => Ok(EventFieldType::Float {
            min: None,
            max: None,
        }),
        "string" | "str" => Ok(EventFieldType::String {
            min_len: None,
            max_len: None,
            ascii_only: false,
        }),
        "bytes" | "binary" => Ok(EventFieldType::Bytes {
            min_len: None,
            max_len: None,
        }),
        "enum" => Ok(EventFieldType::Enum(Vec::new())),
        "vec3" | "vector3" => Ok(EventFieldType::Vec3),
        "player_id" | "playerid" => Ok(EventFieldType::PlayerId),
        "entity_id" | "entityid" => Ok(EventFieldType::EntityId),
        "object" | "record" | "struct" => Ok(EventFieldType::Object {
            fields: Vec::new(),
            allow_extra_fields: false,
        }),
        "any" => Ok(EventFieldType::Any),
        other => Err(ResourceError::InvalidManifest(format!(
            "unknown typed event field type '{other}'"
        ))),
    }
}

fn split_top_level_comma(inner: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut sq_depth = 0i32;
    let mut curly_depth = 0i32;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in inner.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '[' if !in_double && !in_single => sq_depth += 1,
            ']' if !in_double && !in_single => sq_depth -= 1,
            '{' if !in_double && !in_single => curly_depth += 1,
            '}' if !in_double && !in_single => curly_depth -= 1,
            ',' if !in_double && !in_single && sq_depth == 0 && curly_depth == 0 => {
                let piece = inner[start..idx].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_toml_bool(val: &str) -> Result<bool, ResourceError> {
    match val.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(ResourceError::InvalidManifest(format!(
            "expected boolean true/false, got '{other}'"
        ))),
    }
}

fn parse_toml_u32(val: &str) -> Result<u32, ResourceError> {
    val.trim().replace('_', "").parse::<u32>().map_err(|_| {
        ResourceError::InvalidManifest(format!("expected unsigned integer, got '{val}'"))
    })
}

fn parse_toml_usize(val: &str) -> Result<usize, ResourceError> {
    val.trim().replace('_', "").parse::<usize>().map_err(|_| {
        ResourceError::InvalidManifest(format!("expected unsigned integer, got '{val}'"))
    })
}

fn parse_toml_i64(val: &str) -> Result<i64, ResourceError> {
    val.trim().replace('_', "").parse::<i64>().map_err(|_| {
        ResourceError::InvalidManifest(format!("expected signed integer, got '{val}'"))
    })
}

fn parse_toml_finite_f64(val: &str) -> Result<FiniteF64, ResourceError> {
    let parsed = val.trim().replace('_', "").parse::<f64>().map_err(|_| {
        ResourceError::InvalidManifest(format!("expected finite float, got '{val}'"))
    })?;
    FiniteF64::new(parsed)
        .ok_or_else(|| ResourceError::InvalidManifest(format!("non-finite float '{val}' rejected")))
}

fn parse_toml_string(val: &str) -> Result<String, ResourceError> {
    let trimmed = val.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        return Err(ResourceError::InvalidManifest(format!(
                            "unsupported escape \\{other}"
                        )));
                    }
                    None => {
                        return Err(ResourceError::InvalidManifest(
                            "trailing backslash in string".to_owned(),
                        ));
                    }
                }
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    } else if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        Ok(inner.to_owned())
    } else {
        Err(ResourceError::InvalidManifest(format!(
            "expected quoted string, got '{trimmed}'"
        )))
    }
}

fn parse_toml_string_array(val: &str) -> Result<Vec<String>, ResourceError> {
    let trimmed = val.trim();
    let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Err(ResourceError::InvalidManifest(format!(
            "expected string array [...], got '{trimmed}'"
        )));
    };
    let mut items = Vec::new();
    for piece in split_top_level_comma(inner) {
        items.push(parse_toml_string(piece)?);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_resource_toml;

    #[test]
    fn untyped_manifest_parses_with_empty_typed_events() {
        let toml = r#"
[resource]
api_version = 2
name = "legacy-untyped"
version = "1.0.0"

[scripts]
server = ["server/main.lua"]
"#;
        let m = parse_resource_toml(toml).expect("untyped manifest must remain valid");
        assert!(m.events.is_empty());
        assert!(!m.events.strict);
    }

    #[test]
    fn parses_double_bracket_events_and_nested_objects() {
        let toml = r#"
[resource]
api_version = 2
name = "shop-typed"
version = "1.2.0"

[scripts]
server = ["server/main.lua"]

[[events]]
name = "shop:purchase"
direction = "c2s"
version = 2
min_version = 1
max_payload_bytes = 4096
max_collection_len = 16
require_permission = "shop.purchase"
description = "Buy items from a shop"
args = [
  { name = "item_id", type = "string", required = true, min_len = 1, max_len = 32, ascii_only = true },
  { name = "quantity", type = "int", required = true, min = 1, max = 99 },
  { name = "payment", type = "enum", required = true, values = ["cash", "bank"] },
  { name = "tags", type = "array<string>", required = false, max_items = 8, item_max_len = 16 },
  { name = "meta", type = "object", required = false, fields = [
      { name = "shop_id", type = "string", required = true, max_len = 24 },
      { name = "gift", type = "bool", required = false }
    ] }
]

[[events]]
name = "shop:receipt"
direction = "s2c"
version = 1
args = [
  { name = "order_id", type = "string", required = true, max_len = 48 },
  { name = "total_cents", type = "int", required = true, min = 0 }
]
"#;
        let m = parse_resource_toml(toml).expect("valid typed events manifest");
        assert_eq!(m.events.events.len(), 2);
        let purchase = m.events.get("shop:purchase").expect("purchase event");
        assert_eq!(purchase.direction, EventDirection::C2S);
        assert_eq!(purchase.version, 2);
        assert_eq!(purchase.min_version, 1);
        assert_eq!(purchase.max_payload_bytes, 4096);
        assert_eq!(purchase.max_collection_len, 16);
        assert_eq!(
            purchase.require_permission.as_deref(),
            Some("shop.purchase")
        );
        assert_eq!(purchase.args.len(), 5);
        assert_eq!(
            purchase.args[2].field_type,
            EventFieldType::Enum(vec!["cash".to_owned(), "bank".to_owned()])
        );
        match &purchase.args[4].field_type {
            EventFieldType::Object {
                fields,
                allow_extra_fields,
            } => {
                assert!(!allow_extra_fields);
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[0].name, "shop_id");
            }
            other => panic!("expected Object, got {other:?}"),
        }
    }

    #[test]
    fn parses_inline_events_section_c2s_and_s2c() {
        let toml = r#"
[resource]
api_version = 2
name = "inline-events"
version = "1.0.0"

[events]
strict = true
c2s = [
  { name = "trade:offer", version = 1, args = [ { name = "target", type = "player_id" }, { name = "amount", type = "int", min = 1 } ] }
]
s2c = [
  { name = "trade:status", version = 1, args = [ { name = "accepted", type = "bool" } ] }
]
"#;
        let m = parse_resource_toml(toml).expect("inline [events] must parse");
        assert!(m.events.strict);
        assert_eq!(m.events.events.len(), 2);
        assert_eq!(
            m.events.get("trade:offer").unwrap().direction,
            EventDirection::C2S
        );
        assert_eq!(
            m.events.get("trade:status").unwrap().direction,
            EventDirection::S2C
        );
    }

    #[test]
    fn rejects_reserved_system_prefix_and_invalid_constraints() {
        let reserved = r#"
[resource]
api_version = 2
name = "bad-res"
version = "1.0.0"

[[events]]
name = "__am:spoof"
direction = "c2s"
"#;
        assert!(parse_resource_toml(reserved).is_err());

        let bad_version = r#"
[resource]
api_version = 2
name = "bad-ver"
version = "1.0.0"

[[events]]
name = "shop:buy"
version = 1
min_version = 2
"#;
        assert!(parse_resource_toml(bad_version).is_err());

        let bad_field_prefix = r#"
[resource]
api_version = 2
name = "bad-field"
version = "1.0.0"

[[events]]
name = "shop:buy"
args = [ { name = "__am_typed_v", type = "int" } ]
"#;
        assert!(parse_resource_toml(bad_field_prefix).is_err());
    }
}
