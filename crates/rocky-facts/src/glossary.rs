use crate::model::Lang;

/// Language of an installable syntax dictionary pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackLanguage {
    Typescript,
    Rust,
}

impl PackLanguage {
    /// Stable identifier used in concept keys and pack manifests.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Typescript => "typescript",
            Self::Rust => "rust",
        }
    }
}

/// Returns the dictionary pack language for a source language, when one exists.
pub fn pack_language_for(lang: Lang) -> Option<PackLanguage> {
    match lang {
        Lang::Typescript | Lang::Tsx | Lang::Javascript => Some(PackLanguage::Typescript),
        Lang::Rust => Some(PackLanguage::Rust),
        _ => None,
    }
}

/// Stable identifiers for the syntax glossary and its localized copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SyntaxConceptId {
    OptionalProperty = 0,
    UnknownType = 1,
    AnyType = 2,
    Readonly = 3,
    PickType = 4,
    OmitType = 5,
    RecordType = 6,
    PartialType = 7,
    RequiredType = 8,
    AsConst = 9,
    NonNullAssertion = 10,
    NullishCoalescing = 11,
    OptionalChaining = 12,
    ExportType = 13,
    ImportType = 14,
    UnionType = 15,
    IntersectionType = 16,
    Extends = 17,
    Async = 18,
    Await = 19,
    TryOperator = 20,
    OptionType = 21,
    ResultType = 22,
    SerdeDefault = 23,
    SerdeFlatten = 24,
    SerdeSkipSerializingIf = 25,
    Arc = 26,
    Mutex = 27,
    Cow = 28,
    ImplTrait = 29,
    Unwrap = 30,
    Expect = 31,
    IfLet = 32,
    LetElse = 33,
    Lifetime = 34,
}

/// Curated English copy for one syntax concept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxGlossaryEntry {
    pub title: &'static str,
    pub summary: &'static str,
    pub best_practice: &'static str,
}

impl SyntaxConceptId {
    /// Stable wire value. Keep existing discriminants when adding entries.
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub fn from_wire_id(id: u8) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|concept| concept.wire_id() == id)
    }

    /// Stable key in `"<pack>.<snake_case concept>"` form.
    pub const fn key(self) -> &'static str {
        match self {
            Self::OptionalProperty => "typescript.optional_property",
            Self::UnknownType => "typescript.unknown_type",
            Self::AnyType => "typescript.any_type",
            Self::Readonly => "typescript.readonly",
            Self::PickType => "typescript.pick_type",
            Self::OmitType => "typescript.omit_type",
            Self::RecordType => "typescript.record_type",
            Self::PartialType => "typescript.partial_type",
            Self::RequiredType => "typescript.required_type",
            Self::AsConst => "typescript.as_const",
            Self::NonNullAssertion => "typescript.non_null_assertion",
            Self::NullishCoalescing => "typescript.nullish_coalescing",
            Self::OptionalChaining => "typescript.optional_chaining",
            Self::ExportType => "typescript.export_type",
            Self::ImportType => "typescript.import_type",
            Self::UnionType => "typescript.union_type",
            Self::IntersectionType => "typescript.intersection_type",
            Self::Extends => "typescript.extends",
            Self::Async => "typescript.async",
            Self::Await => "typescript.await",
            Self::TryOperator => "rust.try_operator",
            Self::OptionType => "rust.option_type",
            Self::ResultType => "rust.result_type",
            Self::SerdeDefault => "rust.serde_default",
            Self::SerdeFlatten => "rust.serde_flatten",
            Self::SerdeSkipSerializingIf => "rust.serde_skip_serializing_if",
            Self::Arc => "rust.arc",
            Self::Mutex => "rust.mutex",
            Self::Cow => "rust.cow",
            Self::ImplTrait => "rust.impl_trait",
            Self::Unwrap => "rust.unwrap",
            Self::Expect => "rust.expect",
            Self::IfLet => "rust.if_let",
            Self::LetElse => "rust.let_else",
            Self::Lifetime => "rust.lifetime",
        }
    }

    /// Looks up a concept by its stable key.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|concept| concept.key() == key)
    }

    /// Dictionary pack that owns this concept.
    pub const fn pack_language(self) -> PackLanguage {
        match self {
            Self::OptionalProperty
            | Self::UnknownType
            | Self::AnyType
            | Self::Readonly
            | Self::PickType
            | Self::OmitType
            | Self::RecordType
            | Self::PartialType
            | Self::RequiredType
            | Self::AsConst
            | Self::NonNullAssertion
            | Self::NullishCoalescing
            | Self::OptionalChaining
            | Self::ExportType
            | Self::ImportType
            | Self::UnionType
            | Self::IntersectionType
            | Self::Extends
            | Self::Async
            | Self::Await => PackLanguage::Typescript,
            Self::TryOperator
            | Self::OptionType
            | Self::ResultType
            | Self::SerdeDefault
            | Self::SerdeFlatten
            | Self::SerdeSkipSerializingIf
            | Self::Arc
            | Self::Mutex
            | Self::Cow
            | Self::ImplTrait
            | Self::Unwrap
            | Self::Expect
            | Self::IfLet
            | Self::LetElse
            | Self::Lifetime => PackLanguage::Rust,
        }
    }

    pub const ALL: &'static [Self] = &[
        Self::OptionalProperty,
        Self::UnknownType,
        Self::AnyType,
        Self::Readonly,
        Self::PickType,
        Self::OmitType,
        Self::RecordType,
        Self::PartialType,
        Self::RequiredType,
        Self::AsConst,
        Self::NonNullAssertion,
        Self::NullishCoalescing,
        Self::OptionalChaining,
        Self::ExportType,
        Self::ImportType,
        Self::UnionType,
        Self::IntersectionType,
        Self::Extends,
        Self::Async,
        Self::Await,
        Self::TryOperator,
        Self::OptionType,
        Self::ResultType,
        Self::SerdeDefault,
        Self::SerdeFlatten,
        Self::SerdeSkipSerializingIf,
        Self::Arc,
        Self::Mutex,
        Self::Cow,
        Self::ImplTrait,
        Self::Unwrap,
        Self::Expect,
        Self::IfLet,
        Self::LetElse,
        Self::Lifetime,
    ];
}

/// Looks up the English glossary copy for a concept.
pub fn syntax_glossary(concept: SyntaxConceptId) -> SyntaxGlossaryEntry {
    use SyntaxConceptId::*;
    let (title, summary, best_practice) = match concept {
        OptionalProperty => (
            "Optional property",
            "A property marked with ? may be absent from an object.",
            "Handle the missing value before using the property.",
        ),
        UnknownType => (
            "Unknown type",
            "The unknown type accepts any value and requires narrowing before type-specific operations.",
            "Narrow unknown with a check or validate it against a schema before use.",
        ),
        AnyType => (
            "Any type",
            "The any type allows operations without checking whether the value supports them.",
            "Use a concrete type or unknown when the value still needs validation.",
        ),
        Readonly => (
            "Readonly",
            "Readonly prevents writes through a TypeScript property, array, or tuple type.",
            "Use readonly for data that callers should only read. Freeze values separately if runtime protection is needed.",
        ),
        PickType => (
            "Pick type",
            "Pick<T, K> makes a type containing only the named properties of T.",
            "Use Pick when an API needs a small, explicit subset of an existing type.",
        ),
        OmitType => (
            "Omit type",
            "Omit<T, K> makes a type without the named properties of T.",
            "Use Omit when the remaining properties should follow the source type as it evolves.",
        ),
        RecordType => (
            "Record type",
            "Record<K, V> describes an object with keys of type K and values of type V.",
            "Use an explicit key union for a fixed set of required keys.",
        ),
        PartialType => (
            "Partial type",
            "Partial<T> makes all of T's top-level properties optional.",
            "Use Partial for patch inputs and validate nested fields separately.",
        ),
        RequiredType => (
            "Required type",
            "Required<T> makes all of T's top-level properties required.",
            "Use Required after validating or filling in missing properties.",
        ),
        AsConst => (
            "Const assertion",
            "A const assertion preserves literal types, marks object properties readonly, and turns array literals into readonly tuples.",
            "Use as const when exact literal values matter to the type checker.",
        ),
        NonNullAssertion => (
            "Non-null assertion",
            "A postfix ! tells TypeScript to exclude null and undefined from an expression's type.",
            "Prefer a runtime check when the value can actually be missing.",
        ),
        NullishCoalescing => (
            "Nullish coalescing",
            "The ?? operator evaluates its right side only when its left side is null or undefined.",
            "Use ?? for defaults that should preserve values such as 0, false, and the empty string.",
        ),
        OptionalChaining => (
            "Optional chaining",
            "The ?. operator short-circuits access or a call to undefined when its receiver is null or undefined.",
            "Use ?. when a missing receiver is expected and handle undefined if a value is required.",
        ),
        ExportType => (
            "Type-only export",
            "A type-only export exposes a name to TypeScript without exporting a JavaScript value.",
            "Use a type-only export for declarations that consumers only need during type checking.",
        ),
        ImportType => (
            "Type-only import",
            "A type-only import brings a name into TypeScript's type system and is erased from emitted JavaScript.",
            "Use a type-only import when the name is only used in types.",
        ),
        UnionType => (
            "Union type",
            "A union type describes a value that can match any of its member types.",
            "Use a discriminant or a type guard to narrow a union before accessing member-specific properties.",
        ),
        IntersectionType => (
            "Intersection type",
            "An intersection type requires a value to satisfy all of its member types.",
            "Check for incompatible overlapping properties when combining object types.",
        ),
        Extends => (
            "Extends",
            "Extends specifies inheritance in a declaration, a type parameter bound, or an assignability test in a conditional type.",
            "Use a base type or constraint that expresses the minimum contract required.",
        ),
        Async => (
            "Async function",
            "Calling an ordinary async function returns a promise, and calling an async generator function returns an async generator object.",
            "Handle rejections when awaiting the promise or iterating over the generator.",
        ),
        Await => (
            "Await expression",
            "Await suspends the current execution until a promise settles and yields its fulfillment value or throws its rejection.",
            "Start independent work together when it can run concurrently.",
        ),
        TryOperator => (
            "Try operator",
            "The ? operator unwraps success and returns early from the enclosing context on failure or absence.",
            "Use ? when the caller can handle the error or absence.",
        ),
        OptionType => (
            "Option type",
            "Option<T> represents a value as Some(T) or an absence as None.",
            "Use Option for expected absence and handle both variants when the difference matters.",
        ),
        ResultType => (
            "Result type",
            "Result<T, E> represents success as Ok(T) or failure as Err(E).",
            "Choose an error type that gives the caller enough information to respond.",
        ),
        SerdeDefault => (
            "Serde default",
            "Serde's default attribute supplies a value during deserialization when input is missing.",
            "Choose a default that is valid for older or incomplete input.",
        ),
        SerdeFlatten => (
            "Serde flatten",
            "Serde's flatten attribute places a field's map entries or struct fields at the containing object's level.",
            "Check for key collisions between flattened and ordinary fields.",
        ),
        SerdeSkipSerializingIf => (
            "Serde conditional serialization",
            "Serde's skip_serializing_if omits a field from output when its predicate returns true.",
            "Check how the omitted field will be read back when round trips matter.",
        ),
        Arc => (
            "Atomically reference-counted pointer",
            "Arc<T> gives multiple owners shared access to T using an atomic reference count.",
            "Use Arc when ownership must cross threads. Protect shared mutable state separately.",
        ),
        Mutex => (
            "Mutex",
            "A Mutex permits one holder at a time to access the protected value through a lock guard.",
            "Keep the lock guard's scope short and use an async-aware lock if a guard must cross an await.",
        ),
        Cow => (
            "Clone on write",
            "Cow holds borrowed or owned data and can clone borrowed data when mutable access is requested.",
            "Use Cow when callers usually borrow data but sometimes need an owned copy.",
        ),
        ImplTrait => (
            "Impl Trait",
            "Impl Trait expresses a trait bound without naming the concrete type in a function parameter or return type.",
            "Use a named generic parameter when its type must be shared across multiple positions.",
        ),
        Unwrap => (
            "Unwrap",
            "Unwrap extracts a Some or Ok value and panics on None or Err.",
            "Handle the missing or error case when it is possible in normal use.",
        ),
        Expect => (
            "Expect",
            "Expect extracts a Some or Ok value and panics with the supplied message on None or Err.",
            "Use expect for invariants and make the message explain why a value should be present.",
        ),
        IfLet => (
            "If let",
            "If let runs a branch when a value matches a pattern and exposes the pattern's bindings inside that branch.",
            "Use match when several outcomes need separate handling.",
        ),
        LetElse => (
            "Let else",
            "Let else binds a matching pattern in the surrounding scope and requires the else branch to diverge.",
            "Use let else to handle a failed match early when the main path needs the bindings.",
        ),
        Lifetime => (
            "Lifetime",
            "A named lifetime describes how long references can be used in relation to other references.",
            "Let Rust infer lifetimes when it can and name them when the relationship needs to be explicit.",
        ),
    };
    SyntaxGlossaryEntry {
        title,
        summary,
        best_practice,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Lang;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique_and_round_trip() {
        let mut keys = HashSet::new();
        for &concept in SyntaxConceptId::ALL {
            let key = concept.key();
            assert!(keys.insert(key), "duplicate key: {key}");
            assert_eq!(
                SyntaxConceptId::from_key(key),
                Some(concept),
                "key did not round trip: {key}"
            );
        }
    }

    #[test]
    fn wire_ranges_map_to_pack_languages() {
        assert_eq!(
            SyntaxConceptId::from_wire_id(0).map(SyntaxConceptId::pack_language),
            Some(PackLanguage::Typescript)
        );
        assert_eq!(
            SyntaxConceptId::from_wire_id(19).map(SyntaxConceptId::pack_language),
            Some(PackLanguage::Typescript)
        );
        assert_eq!(
            SyntaxConceptId::from_wire_id(20).map(SyntaxConceptId::pack_language),
            Some(PackLanguage::Rust)
        );
        assert_eq!(
            SyntaxConceptId::from_wire_id(34).map(SyntaxConceptId::pack_language),
            Some(PackLanguage::Rust)
        );
        for &concept in SyntaxConceptId::ALL {
            let expected = if concept.wire_id() < 20 {
                PackLanguage::Typescript
            } else {
                PackLanguage::Rust
            };
            assert_eq!(concept.pack_language(), expected, "{concept:?}");
            let prefix = format!("{}.", concept.pack_language().id());
            assert!(
                concept.key().starts_with(&prefix),
                "{concept:?} has key {} without prefix {prefix}",
                concept.key()
            );
        }
    }

    #[test]
    fn pack_language_for_maps_source_languages() {
        assert_eq!(
            pack_language_for(Lang::Typescript),
            Some(PackLanguage::Typescript)
        );
        assert_eq!(pack_language_for(Lang::Tsx), Some(PackLanguage::Typescript));
        assert_eq!(
            pack_language_for(Lang::Javascript),
            Some(PackLanguage::Typescript)
        );
        assert_eq!(pack_language_for(Lang::Rust), Some(PackLanguage::Rust));
        assert_eq!(pack_language_for(Lang::Json), None);
    }

    #[test]
    fn each_concept_has_distinct_concise_glossary_copy() {
        assert_eq!(SyntaxConceptId::ALL.len(), 35);
        let mut titles = HashSet::new();
        for &id in SyntaxConceptId::ALL {
            let entry = syntax_glossary(id);
            assert!(!entry.title.is_empty(), "{id:?}");
            assert!(titles.insert(entry.title), "{id:?}");
            assert!((1..=160).contains(&entry.summary.chars().count()), "{id:?}");
            assert!(
                (1..=160).contains(&entry.best_practice.chars().count()),
                "{id:?}"
            );
        }
    }
}
