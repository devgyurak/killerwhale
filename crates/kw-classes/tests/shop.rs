//! The same small shop in each language, and what is found in it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::path::{Path, PathBuf};

use kw_classes::{Language, Projects, link, read};
use kw_core::classes::{Class, ClassKind, ClassMap, MemberKind, Visibility};
use rstest::rstest;

fn shop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/shop")
}

fn files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
        let path = entry.path();
        if path.is_dir() { files(&path, found) } else { found.push(path) }
    }
    found.sort();
}

fn map(language: &str) -> ClassMap {
    let root = shop().join(language);
    let (mut paths, mut projects, mut parsed) = (Vec::new(), Projects::default(), Vec::new());
    files(&root, &mut paths);
    for path in paths {
        let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
        let text = std::fs::read(&path).unwrap();
        if Projects::is_manifest(name) {
            projects.add(name, std::str::from_utf8(&text).unwrap());
        }
        if Language::of(name).is_some() {
            parsed.extend(read(name, &text));
        }
    }
    link(&parsed.iter().collect::<Vec<_>>(), &projects)
}

fn relations(map: &ClassMap) -> Vec<String> {
    let line = |relation: &kw_core::classes::Relation| {
        let amount = relation.amount.map_or(String::new(), |amount| format!(" {}", amount.label()));
        let members = relation.members.join(", ");
        format!("{} {:?}{amount} {} {members}", relation.from, relation.kind, relation.to).trim_end().to_owned()
    };
    let mut lines: Vec<_> = map.relations.iter().map(line).collect();
    lines.sort();
    lines
}

/// By its last name.
fn class<'a>(map: &'a ClassMap, name: &str) -> &'a Class {
    let is_meant = |class: &&Class| class.name.rsplit('.').next() == Some(name);
    map.classes.iter().find(is_meant).unwrap_or_else(|| panic!("no {name}"))
}

/// What is in the files was compared by hand with what they say.
#[rstest]
fn given_shop_when_linking_then_the_relations_are_those_its_source_states(
    #[values(
        "java",
        "kotlin",
        "csharp",
        "typescript",
        "javascript",
        "python",
        "cpp",
        "swift",
        "php",
        "ruby"
    )] language: &str,
) {
    // Given
    let expected = std::fs::read_to_string(shop().join("expected").join(language).with_extension("txt")).unwrap();

    // When
    let map = map(language);

    // Then
    assert_eq!(relations(&map), expected.lines().collect::<Vec<_>>());
    assert_eq!(map.unresolved, []);
}

#[rstest]
#[case::java("java", ClassKind::Interface, ClassKind::Interface)]
#[case::kotlin("kotlin", ClassKind::Interface, ClassKind::Interface)]
#[case::typescript("typescript", ClassKind::Interface, ClassKind::Interface)]
#[case::python("python", ClassKind::Interface, ClassKind::AbstractClass)]
#[case::cpp("cpp", ClassKind::Interface, ClassKind::AbstractClass)]
fn given_shop_when_reading_then_each_class_has_its_kind(
    #[case] language: &str,
    #[case] auditable: ClassKind,
    #[case] gateway: ClassKind,
) {
    // Given
    let names = ["BaseEntity", "Status", "Auditable", "PaymentGateway", "OrderService"];

    // When
    let map = map(language);

    // Then
    let kinds = names.map(|name| class(&map, name).kind);
    assert_eq!(kinds, [ClassKind::AbstractClass, ClassKind::Enum, auditable, gateway, ClassKind::Class]);
}

#[rstest]
#[case::java("java", ["NEW", "PAID", "SHIPPED"])]
#[case::kotlin("kotlin", ["NEW", "PAID", "SHIPPED"])]
#[case::csharp("csharp", ["New", "Paid", "Shipped"])]
#[case::typescript("typescript", ["New", "Paid", "Shipped"])]
#[case::swift("swift", ["new", "paid", "shipped"])]
#[case::php("php", ["New", "Paid", "Shipped"])]
#[case::python("python", ["NEW", "PAID", "SHIPPED"])]
#[case::cpp("cpp", ["New", "Paid", "Shipped"])]
fn given_shop_when_reading_an_enum_then_its_values_are_constants(#[case] language: &str, #[case] values: [&str; 3]) {
    // Given
    let map = map(language);

    // When
    let status = class(&map, "Status");

    // Then
    let constants = status.members.iter().filter(|member| member.kind == MemberKind::Constant);
    assert_eq!(constants.map(|member| member.name.as_str()).collect::<Vec<_>>(), values);
}

#[rstest]
#[case::java("java", "addLine")]
#[case::kotlin("kotlin", "addLine")]
#[case::csharp("csharp", "AddLine")]
#[case::typescript("typescript", "addLine")]
#[case::javascript("javascript", "addLine")]
#[case::php("php", "addLine")]
#[case::ruby("ruby", "add_line")]
#[case::python("python", "add_line")]
#[case::cpp("cpp", "addLine")]
fn given_method_when_reading_then_it_has_one_parameter_and_the_lines_it_stands_on(
    #[case] language: &str,
    #[case] name: &str,
) {
    // Given
    let map = map(language);

    // When
    let method = class(&map, "Order").members.iter().find(|member| member.name == name).unwrap();

    // Then
    assert_eq!((method.parameters.as_ref().map(Vec::len), method.visibility), (Some(1), Visibility::Public));
    let place = &method.places[0];
    let text = std::fs::read_to_string(shop().join(language).join(&place.path)).unwrap();
    let first = text.lines().nth(place.first as usize - 1).unwrap();
    assert!(first.contains(name), "{first}");
}
