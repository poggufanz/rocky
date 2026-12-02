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
    TypePath = 35,
    UseImport = 36,
    UseAlias = 37,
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
            Self::TypePath => "rust.type_path",
            Self::UseImport => "rust.use_import",
            Self::UseAlias => "rust.use_alias",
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
            | Self::Lifetime
            | Self::TypePath
            | Self::UseImport
            | Self::UseAlias => PackLanguage::Rust,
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
        Self::TypePath,
        Self::UseImport,
        Self::UseAlias,
    ];
}

/// Whether the wire id names a Rust path or import concept.
pub fn is_path_concept(wire: u8) -> bool {
    matches!(
        SyntaxConceptId::from_wire_id(wire),
        Some(SyntaxConceptId::TypePath | SyntaxConceptId::UseImport | SyntaxConceptId::UseAlias)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Lang;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique_and_round_trip() {
        assert_eq!(SyntaxConceptId::ALL.len(), 38);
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
    fn is_path_concept_only_for_paths() {
        for wire in [35, 36, 37] {
            assert!(is_path_concept(wire), "{wire}");
        }
        assert!(!is_path_concept(20));
        assert!(!is_path_concept(0));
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
}
