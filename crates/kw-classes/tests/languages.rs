//! What single languages do in their own way, and names that are not what they look like.

use kw_classes::{Patient, Projects, link, read};
use kw_core::classes::{Class, ClassKind, ClassMap, Doubt, Member, RelationKind, Visibility};
use rstest::rstest;

fn map(files: &[(&str, &str)]) -> ClassMap {
    let mut projects = Projects::default();
    for (path, text) in files.iter().filter(|(path, _)| Projects::is_manifest(path)) {
        projects.add(path, text);
    }
    let parsed: Vec<_> = files.iter().filter_map(|(path, text)| read(path, text.as_bytes())).collect();
    link(&parsed.iter().collect::<Vec<_>>(), &projects)
}

fn relations(map: &ClassMap) -> Vec<(&str, RelationKind, &str)> {
    let mut all: Vec<_> = map.relations.iter().map(|it| (it.from.as_str(), it.kind, it.to.as_str())).collect();
    all.sort();
    all
}

fn class<'a>(map: &'a ClassMap, name: &str) -> &'a Class {
    map.classes.iter().find(|class| class.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn member<'a>(class: &'a Class, name: &str) -> &'a Member {
    class.members.iter().find(|member| member.name == name).unwrap_or_else(|| panic!("no {name}"))
}

#[test]
fn given_rust_type_with_several_impls_when_reading_then_they_are_one_class() {
    // Given
    let shape = "pub trait Shape { fn area(&self) -> f64; }\npub struct Square { pub side: f64, name: String }\n";
    let logic = "use crate::shape::{Shape, Square};\nimpl Shape for Square { fn area(&self) -> f64 { 1.0 } }\nimpl Square { fn new() -> Self { todo!() } }\n";
    let files = [("Cargo.toml", "[package]\nname = \"geo\"\n"), ("src/shape.rs", shape), ("src/logic.rs", logic)];

    // When
    let map = map(&files);

    // Then
    let square = class(&map, "Square");
    assert_eq!((square.kind, square.places.len()), (ClassKind::Struct, 3));
    assert_eq!(member(square, "area").from.as_deref(), Some("Shape"));
    assert_eq!((member(square, "new").is_static, member(square, "area").is_static), (true, false));
    assert_eq!(
        (member(square, "side").visibility, member(square, "name").visibility),
        (Visibility::Public, Visibility::Private)
    );
    assert_eq!(relations(&map), [(square.id.as_str(), RelationKind::Implements, class(&map, "Shape").id.as_str())]);
}

#[rstest]
#[case::variant_of_rust(
    "src/a.rs",
    "enum Command {\n    Install {\n        /// Defaults to all.\n        #[arg(long)]\n        agent: Option<Kind>, // or none\n        force: bool,\n    },\n}\n",
    "Install",
    "{ agent: Option<Kind>, force: bool }"
)]
#[case::on_one_row("src/a.rs", "enum Command { Install { agent: Kind, } }\n", "Install", "{ agent: Kind, }")]
#[case::field_of_typescript(
    "src/a.ts",
    "class Shop {\n  open: Map<\n    string, // the day\n    Hours\n  >;\n}\n",
    "open",
    "Map<string, Hours>"
)]
fn given_comments_and_attributes_within_a_type_when_reading_then_only_the_type_is_shown(
    #[case] path: &str,
    #[case] text: &str,
    #[case] name: &str,
    #[case] expected: &str,
) {
    // Given
    let files = [(path, text)];

    // When
    let map = map(&files);

    // Then
    assert_eq!(member(&map.classes[0], name).of.as_deref(), Some(expected));
}

#[test]
fn given_name_of_an_associated_type_when_a_class_has_it_too_then_it_is_not_meant() {
    // Given
    let text = "pub struct Item;\npub struct Order;\npub struct Shop { x: u8 }\nimpl Shop { pub fn all(&self) -> impl Iterator<Item = Order> { std::iter::empty() } }\n";

    // When
    let map = map(&[("src/lib.rs", text)]);

    // Then
    let (shop, order) = (&class(&map, "Shop").id, &class(&map, "Order").id);
    assert_eq!(relations(&map), [(shop.as_str(), RelationKind::Uses, order.as_str())]);
    assert_eq!(map.unresolved, []);
}

#[test]
fn given_go_methods_in_another_file_when_reading_then_they_belong_to_their_type() {
    // Given
    let order = "package shop\n\ntype Order struct {\n\tLines []*Line\n\ttotal int\n}\n\ntype Line struct{}\n";
    let logic = "package shop\n\nfunc (o *Order) Add(line Line) error { return nil }\n";

    // When
    let map = map(&[("go.mod", "module example.com/shop\n"), ("order.go", order), ("logic.go", logic)]);

    // Then
    let order = class(&map, "Order");
    assert_eq!(member(order, "Add").parameters, Some(vec!["Line".to_owned()]));
    assert_eq!(
        (member(order, "Lines").visibility, member(order, "total").visibility),
        (Visibility::Public, Visibility::Internal)
    );
    assert_eq!(relations(&map), [(order.id.as_str(), RelationKind::Holds, class(&map, "Line").id.as_str())]);
}

#[test]
fn given_two_classes_of_one_name_when_the_file_does_not_say_which_then_no_relation_is_drawn() {
    // Given
    let files = [
        ("a/Order.java", "package a; public class Order {}"),
        ("b/Order.java", "package b; public class Order {}"),
        ("c/Shop.java", "package c; public class Shop { Order order; }"),
        ("d/Shop.java", "package d; import a.*; import b.*; public class Shop { Order order; }"),
    ];

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), []);
    let doubts: Vec<_> = map.unresolved.iter().map(|it| (it.class.as_str(), it.name.as_str(), it.doubt)).collect();
    assert_eq!(doubts, [("c/Shop", "Order", Doubt::Unexplained), ("d/Shop", "Order", Doubt::Ambiguous)]);
}

/// The import says that it is somebody else's.
#[rstest]
#[case::java(&[("a/Order.java", "package a; public class Order {}"), ("c/Shop.java", "package c; import org.other.Order; public class Shop { Order order; }")])]
#[case::typescript(&[("a/order.ts", "export class Order {}"), ("c/shop.ts", "import { Order } from 'other';\nexport class Shop { order: Order; }")])]
#[case::python(&[("a/order.py", "class Order:\n    pass\n"), ("c/shop.py", "from other import Order\nclass Shop:\n    order: Order\n")])]
#[case::rust(&[("Cargo.toml", "[package]\nname = \"a\"\n"), ("src/order.rs", "pub struct Order;"), ("src/shop.rs", "use other::Order;\npub struct Shop { order: Order }")])]
fn given_class_of_a_library_when_the_project_has_one_of_that_name_then_it_is_not_meant(#[case] files: &[(&str, &str)]) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!((relations(&map), map.unresolved.len()), (vec![], 0));
}

#[test]
fn given_text_that_is_not_utf8_or_broken_when_reading_then_the_rest_is_still_found() {
    // Given
    let text = b"public class Order { String name = \"\xff\"; void }\nclass Line {}\n";

    // When
    let file = read("Order.java", text).unwrap();

    // Then
    assert!(file.has_errors());
    let map = link(&[&file], &Projects::default());
    assert_eq!(class(&map, "Line").kind, ClassKind::Class);
}

/// The stack of the thread must not run out.
#[rstest]
#[case::values("Order.java", "class Order { int a = ", "(", "1", ")", "; }")]
#[case::classes("Order.java", "", "class A { ", "", "}", "")]
#[case::kotlin_classes("Order.kt", "", "class A { ", "", "}", "")]
#[case::kotlin_companions("Order.kt", "class A { ", "companion object { ", "", "}", "}")]
#[case::namespaces("Order.cs", "", "namespace A { ", "", "}", "")]
#[case::csharp_classes("Order.cs", "", "class A { ", "", "}", "")]
#[case::arguments("order.ts", "class Order { a: ", "Array<", "B", ">", " }")]
#[case::modules("order.ts", "", "namespace A { ", "", "}", "")]
#[case::unions("order.ts", "class Order { a: ", "B | ", "C", "", " }")]
#[case::arrays("order.ts", "class Order { a: B", "[]", "", "", " }")]
#[case::names("order.rs", "struct Order { a: ", "b::", "C", "", " }")]
#[case::uses("order.rs", "use ", "a::{", "b", "}", ";")]
#[case::rust_modules("order.rs", "", "mod a { ", "", "}", "")]
#[case::blocks("order.rs", "fn f() ", "{", "", "}", "")]
#[case::python_unions("order.py", "class Order:\n    a: ", "B | ", "C", "", "\n")]
#[case::python_names("order.py", "class Order:\n    a: ", "b.", "C", "", "\n")]
#[case::pointers("order.h", "struct Order { int ", "*", "a", "", "; };")]
#[case::spaces("order.h", "", "namespace a { ", "", "}", "")]
#[case::cpp_classes("order.h", "", "struct A { ", "", "};", "")]
#[case::go("order.go", "package a\ntype Order struct { A ", "[]", "B", "", " }")]
fn given_very_deep_text_when_reading_then_it_ends(
    #[case] path: &str,
    #[case] before: &str,
    #[case] open: &str,
    #[case] inner: &str,
    #[case] close: &str,
    #[case] after: &str,
) {
    // Given
    let text = format!("{before}{}{inner}{}{after}", open.repeat(20_000), close.repeat(20_000));

    // When
    let file = read(path, text.as_bytes());

    // Then
    assert!(link(&file.iter().collect::<Vec<_>>(), &Projects::default()).classes.len() <= 200);
}

#[test]
fn given_text_that_keeps_the_parser_busy_when_reading_then_it_ends_and_the_file_counts_as_broken() {
    // Given
    let text = format!("class A {{ void B() {{ {} }} }}", "a<".repeat(40_000));
    let start = std::time::Instant::now();

    // When
    let mut patient = Patient::default();
    let busy = patient.read("A.cs", text.into_bytes()).unwrap();
    let next = patient.read("B.cs", b"class B {}".to_vec()).unwrap();

    // Then
    assert_eq!([&busy, &next].map(|file| (file.has_errors(), file.is_given_up())), [(true, true), (false, false)]);
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

#[rstest]
#[case::remark_and_attribute(
    "a.rs",
    "struct A;\nimpl A {\n    /// Pays.\n    #[inline]\n    fn pay(&self) {\n    }\n}\n",
    (3, 6)
)]
#[case::several_remarks("a.rs", "struct A;\nimpl A {\n    // One\n    // Two\n    fn pay(&self) {}\n}\n", (3, 5))]
#[case::remark_over_several_rows("A.java", "class A {\n  /**\n   * Pays.\n   */\n  void pay() {}\n}\n", (2, 5))]
#[case::remark_of_a_section("A.java", "class A {\n  // Money\n\n  void pay() {}\n}\n", (4, 4))]
#[case::remark_of_the_row_before("a.ts", "class A {\n  one: B; // why\n  pay: C;\n}\n", (3, 3))]
#[case::member_before("A.java", "class A {\n  int one;\n  void pay() {}\n}\n", (3, 3))]
#[case::python("a.py", "class A:\n    # Pays.\n    def pay(self):\n        pass\n\n    def other(self):\n        pass\n", (2, 4))]
#[case::python_beside_the_class("a.py", "class A:  # Shop\n    def pay(self):\n        pass\n", (2, 3))]
fn given_member_when_reading_then_its_place_has_what_stands_directly_above_it(
    #[case] path: &str,
    #[case] text: &str,
    #[case] expected: (u32, u32),
) {
    // Given
    let files = [(path, text)];

    // When
    let map = map(&files);

    // Then
    let place = &member(&map.classes[0], "pay").places[0];
    assert_eq!((place.first, place.last), expected);
}

/// The outline is what a class is besides its members.
#[rstest]
#[case::order("class A { int a; int b; }", true)]
#[case::member_more("class A { int a; int b; int c; void d() {} }", true)]
#[case::space("class A\n{\n  int a;\n\n  int b;\n}", true)]
#[case::remark_of_a_member("class A {\n  /** One. */\n  int a;\n  int b;\n}", true)]
#[case::above("class A extends B { int a; int b; }", false)]
#[case::annotation("@Old class A { int a; int b; }", false)]
#[case::between("class A { int a; { run(); } int b; }", false)]
#[case::at_the_end("class A { int a; int b; { run(); } }", false)]
fn given_class_written_differently_when_reading_then_its_outline_tells_what_is_not_a_member(
    #[case] text: &str,
    #[case] is_same: bool,
) {
    // Given
    let before = map(&[("A.java", "class A { int b; int a; }")]);

    // When
    let after = map(&[("A.java", text)]);

    // Then
    assert_eq!(class(&after, "A").outline == class(&before, "A").outline, is_same);
}

#[rstest]
#[case::name_in_quotes("a.py", "class Order:\n    pass\nclass Cart:\n    order: \"Order\"\n")]
#[case::name_in_quotes_in_a_list("a.py", "class Order:\n    pass\nclass Cart:\n    order: list[\"Order\"]\n")]
#[case::from_the_outermost(
    "a.cs",
    "class Order {}\nnamespace A { class Order {} class Cart { global::Order order; } }"
)]
fn given_name_written_in_an_unusual_way_when_reading_then_it_is_followed(#[case] path: &str, #[case] text: &str) {
    // Given
    let files = [(path, text)];

    // When
    let map = map(&files);

    // Then
    let order = map.classes.iter().find(|class| class.name == "Order").unwrap();
    assert_eq!(relations(&map), [(class(&map, "Cart").id.as_str(), RelationKind::Holds, order.id.as_str())]);
}

#[test]
fn given_text_in_a_type_of_typescript_when_reading_then_it_names_no_class() {
    // Given
    let files = [("a.ts", "class Order {}\nclass Cart { kind: \"Order\" }\n")];

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), []);
}
