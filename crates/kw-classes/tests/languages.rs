//! What single languages do in their own way, and names that are not what they look like.

use kw_classes::{Patient, Projects, link, read};
use kw_core::classes::{Class, ClassKind, ClassMap, Doubt, Member, RelationKind, Visibility};
use rstest::rstest;

fn map(files: &[(&str, &str)]) -> ClassMap {
    let mut projects = Projects::default();
    for (path, text) in files.iter().filter(|(path, _)| Projects::is_manifest(path)) {
        projects.add(path, text);
    }
    let sources = files.iter().filter(|(path, _)| !Projects::is_manifest(path));
    let parsed: Vec<_> = sources.filter_map(|(path, text)| read(path, text.as_bytes())).collect();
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

#[test]
fn given_class_that_another_target_keeps_for_itself_when_naming_it_then_it_is_said_to_be_unexplained() {
    // Given
    let files = [
        (
            "Package.swift",
            "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\"), .target(name: \"App\")])",
        ),
        ("Sources/Core/Order.swift", "class Order {}"),
        ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order }"),
        ("Sources/App/Bag.swift", "import Core\nimport Foundation\nclass Bag { let order: Order }"),
    ];

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), []);
    let doubts: Vec<_> = map.unresolved.iter().map(|it| (it.class.as_str(), it.name.as_str(), it.doubt)).collect();
    // Foundation could have one, too.
    assert_eq!(doubts, [("Cart", "Order", Doubt::Unexplained)]);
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
#[case::javascript_calls("order.js", "", "f(", "1", ")", "")]
#[case::javascript_names("order.js", "", "a.", "b", "", " = class {}")]
#[case::javascript_values("order.js", "", "a = ", "class {}", "", "")]
#[case::javascript_constructor("order.js", "class Order { constructor() { ", "{", "", "}", "} }")]
#[case::swift_classes("Order.swift", "", "class A { ", "", "}", "")]
#[case::swift_types("Order.swift", "class A { let b: ", "[", "C", "]", " }")]
#[case::php_types("Order.php", "<?php class A { public ", "(", "B", ")", " $b; }")]
#[case::php_blocks("Order.php", "<?php ", "{", "", "}", "")]
#[case::ruby_modules("order.rb", "", "module A; ", "", "end; ", "")]
#[case::ruby_names("order.rb", "class ", "A::", "B", "", "; end")]
#[case::ruby_calls("order.rb", "class A; ", "private ", "def b; end", "", "; end")]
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
#[case::swift("a.swift", "class A {\n  /// Pays.\n  @objc\n  func pay() {}\n}\n", (2, 4))]
#[case::php("a.php", "<?php\nclass A {\n  /** Pays. */\n  #[Old]\n  function pay() {}\n}\n", (3, 5))]
#[case::ruby("a.rb", "class A\n  # Pays.\n  private def pay\n  end\nend\n", (2, 4))]
#[case::javascript("a.js", "class A {\n  /** Pays. */\n  @old\n  pay() {}\n}\n", (2, 4))]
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

/// The name, how it is seen, and whether it belongs to the class itself.
fn members(class: &Class) -> Vec<String> {
    let line = |member: &Member| {
        let place = if member.is_static { " static" } else { "" };
        format!("{:?}{place} {:?} {}", member.visibility, member.kind, member.signature())
    };
    class.members.iter().map(line).collect()
}

#[test]
fn given_older_javascript_when_a_function_has_a_prototype_then_it_is_a_class() {
    // Given
    let text = "function Order(lines) {\n  this.lines = lines;\n}\nfunction format() {}\nOrder.prototype = {\n  constructor: Order,\n  add: function (line) {},\n  sum() {}\n};\nOrder.prototype.last = null;\nObject.defineProperty(Order.prototype, 'total', { get: format });\nObject.assign(Order.prototype, { pay: (card) => 1 }, Loud.prototype);\nOrder.of = function () {};\nOrder.Line = class {};\nOrder.prototype.__proto__ = Base.prototype;\nfunction Loud() {}\nLoud.prototype.shout = function () {};\nclass Base {}\n";

    // When
    let map = map(&[("a.js", text)]);

    // Then
    let order = class(&map, "Order");
    let expected = [
        "Public Constructor constructor(lines)",
        "Public Field lines",
        "Public Method add(line)",
        "Public Method sum()",
        "Public Field last",
        "Public Property total",
        "Public Method pay(card)",
        "Public static Method of()",
    ];
    assert_eq!(members(order), expected);
    assert_eq!(
        relations(&map),
        [("a/Order", RelationKind::Extends, "a/Base"), ("a/Order", RelationKind::Extends, "a/Loud")]
    );
    assert_eq!(class(&map, "Order.Line").kind, ClassKind::Class);
    assert_eq!(members(class(&map, "a.js")), ["Public Method format()"]);
}

#[rstest]
#[case::name("function Order() {}\nmodule.exports = Order;\nmodule.exports.prototype.pay = function () {};\n", "Order")]
#[case::before_it_is_exported(
    "module.exports.prototype = { pay() {} };\nfunction Order() {}\nmodule.exports = Order;\n",
    "Order"
)]
#[case::function("module.exports = function Order() {};\nmodule.exports.prototype.pay = function () {};\n", "Order")]
#[case::variable(
    "var Order = module.exports = function () {};\nmodule.exports.prototype.pay = function () {};\n",
    "Order"
)]
#[case::with_a_name_of_its_own(
    "module.exports = Order = function () {};\nmodule.exports.prototype.pay = function () {};\n",
    "Order"
)]
#[case::under_two_names(
    "function Order() {}\nvar own = module.exports = Order;\nmodule.exports.prototype.pay = function () {};\n",
    "Order"
)]
#[case::exported_before(
    "exports.Order = function () {};\nmodule.exports = exports.Order;\nmodule.exports.prototype.pay = function () {};\n",
    "Order"
)]
#[case::without_a_name("module.exports = function () {};\nmodule.exports.prototype.pay = function () {};\n", "default")]
#[case::mixed(
    "function Order() {}\nmodule.exports = Order;\nObject.assign(module.exports.prototype, { pay() {} });\n",
    "Order"
)]
#[case::above(
    "function Order() {}\nOrder.prototype.pay = function () {};\nutil.inherits(module.exports, Base);\nmodule.exports = Order;\n",
    "Order"
)]
fn given_function_that_a_file_exports_as_a_whole_when_that_gets_a_prototype_then_it_is_a_class(
    #[case] text: &str,
    #[case] name: &str,
) {
    // Given
    let cart = "const Own = require('./order');\nclass Cart { order = new Own(); }\n";

    // When
    let map = map(&[("order.js", &format!("{text}class Base {{}}\n")), ("cart.js", cart)]);

    // Then
    assert_eq!(members(class(&map, name))[..], ["Public Constructor constructor()", "Public Method pay()"]);
    let own = format!("order/{name}");
    assert!(relations(&map).contains(&("cart/Cart", RelationKind::Holds, &own)));
    let has_base = relations(&map).contains(&(&own, RelationKind::Extends, "order/Base"));
    assert_eq!(has_base, text.contains("Base"));
}

#[rstest]
#[case::one_after_the_other("module.exports = B;")]
#[case::in_a_condition("if (old) {\n  module.exports = B;\n}")]
#[case::in_a_part("old && (module.exports = B);")]
fn given_two_functions_as_a_whole_when_one_gets_a_prototype_then_nobody_guesses_which(#[case] second: &str) {
    // Given
    let first = "function A() {}\nfunction B() {}\nmodule.exports = A;";
    let text = format!("{first}\n{second}\nmodule.exports.prototype.pay = 1;\n");

    // When
    let map = map(&[("a.js", &text)]);

    // Then
    assert_eq!(map.classes.iter().map(|it| it.name.as_str()).collect::<Vec<_>>(), ["a.js"]);
}

#[test]
fn given_very_long_name_as_a_whole_when_its_prototype_gets_much_then_it_is_not_written_each_time() {
    // Given
    let long = "a".repeat(200_000);
    let rows = "module.exports.prototype.x = 1;\n".repeat(6_000);
    let text = format!("function {long}() {{}}\nmodule.exports = {long};\n{rows}");

    // When
    let map = map(&[("a.js", &text)]);

    // Then
    assert_eq!(map.classes.iter().map(|it| it.kind).collect::<Vec<_>>(), [ClassKind::File]);
}

#[test]
fn given_manifest_with_very_many_paths_when_reading_then_only_the_first_targets_are_known() {
    // Given
    let sources = "\"\",".repeat(300_000);
    let text = format!(
        "let package = Package(name: \"Shop\", targets: [.target(name: \"A\", path: \"Lib\"), .target(name: \"B\", path: \"App\", sources: [{sources}])])"
    );
    let mut projects = Projects::default();
    projects.add("Package.swift", &text);
    let files = [("Lib/Order.swift", "class Order {}"), ("Lib/Cart.swift", "class Cart { let order: Order }")];
    let files = files.map(|(path, text)| read(path, text.as_bytes()).unwrap());

    // When
    let map = link(&files.iter().collect::<Vec<_>>(), &projects);

    // Then
    assert_eq!(relations(&map), [("Cart", RelationKind::Holds, "Order")]);
}

#[test]
fn given_many_files_with_names_from_elsewhere_when_linking_then_it_ends_soon() {
    // Given
    let names: String = (0..30).map(|at| format!("  let a{at}: UIView{at}\n")).collect();
    let text = |at| format!("import UIKit\nimport Foundation\nclass Order{at} {{\n{names}}}\n");
    let file = |at: usize| read(&format!("Sources/T{at}/a.swift"), text(at).as_bytes()).unwrap();
    let files: Vec<_> = (0..6000).map(file).collect();
    let mut projects = Projects::default();
    projects.add("Package.swift", "let package = Package(name: \"Shop\")");
    let start = std::time::Instant::now();

    // When
    let map = link(&files.iter().collect::<Vec<_>>(), &projects);

    // Then
    assert_eq!(map.relations.len(), 0);
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn given_classes_in_an_object_of_javascript_when_reading_then_they_are_named_with_it() {
    // Given
    let text = "var SHOP = {};\nSHOP.Order = function (lines) {};\nSHOP.Order.prototype.pay = function () {};\nSHOP.Line = class {};\nSHOP.format = function () {};\nwindow.Card = class { order = new SHOP.Order(); };\nglobalThis.Cash = class extends SHOP.Line {};\nexports.pay = {};\nexports.pay.Bank = class extends Card {};\n";

    // When
    let map = map(&[("a.js", text)]);

    // Then
    assert_eq!(
        relations(&map),
        [
            ("a/Card", RelationKind::Holds, "a/SHOP/Order"),
            ("a/Cash", RelationKind::Extends, "a/SHOP/Line"),
            ("a/pay/Bank", RelationKind::Extends, "a/Card"),
        ]
    );
    assert_eq!(members(class(&map, "Order")), ["Public Constructor constructor(lines)", "Public Method pay()"]);
}

#[test]
fn given_several_variables_of_swift_before_one_type_when_reading_then_each_has_it() {
    // Given
    let text = "class Line {}\nclass Order {\n  var a = 1, b, c: Line\n}\n";

    // When
    let map = map(&[("a.swift", text)]);

    // Then
    assert_eq!(members(class(&map, "Order")), ["Internal Field a", "Internal Field b: Line", "Internal Field c: Line"]);
}

#[test]
fn given_typescript_when_a_file_is_built_beside_it_then_the_class_keeps_its_name() {
    // Given
    let source = ("order.ts", "export class Order {}");

    // When
    let map = map(&[source, ("order.js", "exports.Order = class Order {};")]);

    // Then
    let ids: Vec<_> = map.classes.iter().filter(|it| it.kind == ClassKind::Class).map(|it| it.id.as_str()).collect();
    assert_eq!(ids, ["order/Order", "order/Order@order.js"]);
}

#[test]
fn given_very_many_supertypes_when_linking_then_it_ends_soon_and_the_file_counts_as_broken() {
    // Given
    let modules: String = (0..20_000).map(|at| format!("  include Loud{at}\n")).collect();
    let start = std::time::Instant::now();

    // When
    let file = read("a.rb", format!("class Order\n{modules}end\n").as_bytes()).unwrap();
    let map = link(&[&file], &Projects::default());

    // Then
    assert!(file.has_errors());
    assert_eq!(class(&map, "Order").outside.len(), 200);
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

/// How the class is called where all of its module was taken.
fn name_after(import: &str) -> &str {
    if import.contains("lib =") { "lib.Order" } else { "Order" }
}

#[rstest]
#[case::whole(&[("lib/order.js", "class Order {}\nmodule.exports = Order;")], "const Order = require('./lib/order');")]
#[case::name(&[("lib/order.js", "exports.Order = class {};")], "const { Order } = require('./lib/order');")]
#[case::name_behind_a_dot(&[("lib/order.js", "exports.Order = class {};")], "const Order = require('./lib/order').Order;")]
#[case::another_name(&[("lib/order.js", "class Order {}\nmodule.exports = { Bill: Order };")], "const { Bill: Order } = require('./lib/order.js');")]
#[case::module(&[("lib/order.js", "class Order {}\nmodule.exports = { Order };")], "const lib = require('./lib/order');\nconst Order = 1;")]
#[case::passed_on(&[("lib/order.js", "module.exports = class Order {};"), ("lib/index.js", "module.exports = require('./order');")], "const Order = require('./lib');")]
#[case::by_import(&[("lib/order.js", "module.exports = class Order {};")], "import Order from './lib/order.js';")]
#[case::with_more_than_the_file(&[("lib/order.js", "module.exports = class Order {};")], "const Order = require('./lib/order', {});")]
#[case::imported_and_given_on(&[("lib/order.js", "export class Order {}"), ("lib/index.js", "import { Order } from './order';\nexport default Order;")], "import Order from './lib';")]
#[case::types_beside_it(&[("lib/order.js", "exports.Order = class Order {};"), ("lib/order.d.ts", "export class Order {}")], "import { Order } from './lib/order';")]
fn given_module_of_javascript_when_its_class_is_taken_then_it_is_followed(
    #[case] lib: &[(&str, &str)],
    #[case] import: &str,
) {
    // Given
    let class = name_after(import);
    let shop = format!("{import}\nclass Shop {{\n  last;\n  constructor() {{ this.last = new {class}(); }}\n}}\n");
    let files: Vec<_> = lib.iter().copied().chain([("shop.js", shop.as_str())]).collect();

    // When
    let map = map(&files);

    // Then
    let found: Vec<_> = relations(&map).into_iter().map(|it| (it.0, it.1)).collect();
    assert_eq!(found, [("shop/Shop", RelationKind::Holds)]);
    assert!(map.relations[0].to.starts_with("lib/order/Order"), "{}", map.relations[0].to);
}

/// What is only known while the program runs is not guessed.
#[rstest]
#[case::made_by_a_function("a.js", "class Base {}\nclass Order extends Loud(Base) {}")]
#[case::object_mixed_in("a.js", "const Loud = {};\nclass Order {}\nObject.assign(Order.prototype, Loud);")]
#[case::plain_function("a.js", "function Base() {}\nclass Order { constructor() { this.base = Base(); } }")]
#[case::parameter("a.js", "class Base {}\nclass Order { constructor({ Base }) { this.base = new Base(); } }")]
#[case::name_of_the_constructor(
    "a.js",
    "class Base {}\nclass Order { constructor() { const [Base = 1] = all; this.base = new Base(); } }"
)]
#[case::parameter_of_a_function(
    "a.js",
    "class Base {}\nfunction Order(Base) { this.base = new Base(); }\nOrder.prototype.pay = 1;"
)]
#[case::another_function("a.js", "class Base {}\nclass Order { run() { this.base = new Base(); } }")]
#[case::call_of_swift("a.swift", "class Base {}\nclass Order { let base = Base.shared }")]
#[case::comment_of_php("a.php", "<?php\nclass Base {}\nclass Order {\n  /** @var Base */\n  private $base;\n}")]
#[case::rails("a.rb", "class Base; end\nclass Order\n  belongs_to :base\nend")]
#[case::from_the_outside("a.rb", "module Base; end\nclass Order; end\nOrder.include(Base)")]
fn given_relation_that_only_running_shows_when_reading_then_none_is_drawn(#[case] path: &str, #[case] text: &str) {
    // Given
    let files = [(path, text)];

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), []);
    assert_eq!(class(&map, "Order").name, "Order");
}

#[test]
fn given_extensions_of_swift_when_reading_then_they_belong_to_their_type() {
    // Given
    let order = "public struct Order {\n  var a = 1, b: Line?\n  private(set) var c: Int\n}\nstruct Line {}\nprotocol Payable {\n  func pay()\n}\n";
    let more = "public extension Order: Payable, Codable {\n  func pay() {}\n  fileprivate static var last: Line { Line() }\n  enum Kind {\n    case one(Line)\n  }\n}\nextension Int {\n  func asLine() -> Line { Line() }\n}\n";

    // When
    let map = map(&[("Order.swift", order), ("Order+Pay.swift", more)]);

    // Then
    let order = class(&map, "Order");
    let expected = [
        "Internal Field a",
        "Internal Field b: Line?",
        "Internal Field c: Int",
        "Public Method pay()",
        "Private static Property last: Line",
    ];
    assert_eq!(members(order), expected);
    assert_eq!((order.places.len(), &order.outside[..]), (2, &["Codable".to_owned()][..]));
    let expected = [
        ("Order", RelationKind::Implements, "Payable"),
        ("Order", RelationKind::Holds, "Line"),
        ("Order/Kind", RelationKind::Holds, "Line"),
    ];
    assert_eq!(relations(&map), expected);
    assert_eq!(members(class(&map, "Order+Pay.swift")), ["Internal Method Int.asLine(): Line"]);
}

#[test]
fn given_class_of_ruby_in_several_files_when_reading_then_it_is_one() {
    // Given
    let first = "class Order\n  attr_reader :lines, :total\n  def initialize(lines, now: nil, *rest, &block)\n    @lines = lines\n    @total = Money.new\n  end\n  class << self\n    def last; end\n    private\n    def find; end\n  end\n  protected\n  def sum; end\n  private\n  def check; end\n  public def pay(card = nil); end\n  def hidden; end\nend\nclass Money; end\n";
    let second = "class Order\n  LARGEST = 3\n  def self.of(line); end\n  def more; end\n  alias_method :plus, :more\n  private_class_method :of\n  private :more\n  private_constant :LARGEST\nend\n";

    // When
    let map = map(&[("Gemfile", ""), ("a/order.rb", first), ("b/order.rb", second)]);

    // Then
    let order = class(&map, "Order");
    let expected = [
        "Public Property lines",
        "Public Property total: Money",
        "Public Constructor initialize(lines, now:, *rest, &block)",
        "Public static Method last()",
        "Private static Method find()",
        "Protected Method sum()",
        "Private Method check()",
        "Public Method pay(card)",
        "Private Method hidden()",
        "Private static Constant constant LARGEST",
        "Private static Method of(line)",
        "Private Method more()",
        "Public Method plus",
    ];
    assert_eq!((order.places.len(), members(order)), (2, expected.map(str::to_owned).to_vec()));
    assert_eq!(relations(&map), [("Order", RelationKind::Holds, "Money")]);
}

#[test]
fn given_methods_of_a_ruby_class_outside_of_it_when_reading_then_they_belong_to_it() {
    // Given
    let more = "class << Order\n  attr_reader :last\n  def make; end\n  private\n  def find; end\nend\ndef Order.of(line); end\ndef Bill.pay; end\n";

    // When
    let map = map(&[("order.rb", "class Order\nend\n"), ("more.rb", more)]);

    // Then
    let expected = [
        "Public static Property last",
        "Public static Method make()",
        "Private static Method find()",
        "Public static Method of(line)",
    ];
    assert_eq!(members(class(&map, "Order")), expected);
    assert_eq!(members(class(&map, "more.rb")), ["Public static Method Bill::pay()"]);
}

#[test]
fn given_nested_type_that_another_target_keeps_when_it_is_named_then_that_is_said() {
    // Given
    let core = ("Sources/Core/Order.swift", "public class Order { class Line {} }");
    let app = ("Sources/App/Cart.swift", "import Core\nclass Cart { let line: Order.Line }");

    // When
    let map = map(&[("Package.swift", "let package = Package(name: \"Shop\")"), core, app]);

    // Then
    let doubts: Vec<_> = map.unresolved.iter().map(|it| (it.class.as_str(), it.name.as_str())).collect();
    assert_eq!((doubts, relations(&map).len()), (vec![("Cart", "Order.Line")], 0));
}

#[test]
fn given_module_that_only_holds_classes_when_reading_ruby_then_it_is_no_class() {
    // Given
    let text = "module Shop\n  # One.\n  class Order; end\nend\nmodule Loud\n  def shout; end\n  class Error < StandardError; end\nend\nmodule Empty; end\n";

    // When
    let map = map(&[("a.rb", text)]);

    // Then
    let shown: Vec<_> = map.classes.iter().map(|class| (class.id.as_str(), class.space.as_str(), class.kind)).collect();
    let expected = [
        ("Shop/Order", "Shop", ClassKind::Class),
        ("Loud", "", ClassKind::Trait),
        ("Loud/Error", "Loud", ClassKind::Class),
        ("Empty", "", ClassKind::Trait),
        ("file:a.rb", "", ClassKind::File),
    ];
    assert_eq!(shown, expected);
}

#[test]
fn given_class_of_php_when_reading_then_its_members_are_as_written() {
    // Given
    let text = "<?php\nabstract class Order {\n  final protected const int A = 1, B = 2;\n  var $old;\n  public private(set) string $name = '';\n  public string $full { get => $this->name; }\n  public function __construct(private ?Line $line, $count = 0) {}\n  abstract protected static function of(Line &$line, int ...$counts): static;\n}\nclass Line {}\nconst TOP = 1;\nfunction sum(array $all) {}\n";

    // When
    let map = map(&[("a.php", text)]);

    // Then
    let order = class(&map, "Order");
    let expected = [
        "Protected static Constant A: int",
        "Protected static Constant B: int",
        "Public Field old",
        "Public Field name: string",
        "Public Property full: string",
        "Public Constructor __construct(?Line, $count)",
        "Private Field line: ?Line",
        "Protected static Method of(Line, int...): static",
    ];
    assert_eq!((order.kind, members(order)), (ClassKind::AbstractClass, expected.map(str::to_owned).to_vec()));
    assert_eq!(members(class(&map, "a.php")), ["Public Constant constant TOP", "Public Method sum(array)"]);
}

/// A part of a class that stands outside of it is not in its outline twice, nor missed.
#[rstest]
#[case::swift(
    "a.swift",
    "class A {}\nextension A {\n  func b() {}\n}\n",
    "class A {}\nextension A {\n  func b() {}\n  func c() {}\n}\n",
    true
)]
#[case::swift_condition(
    "a.swift",
    "class A {}\nextension A {\n  func b() {}\n}\n",
    "class A {}\nextension A where B: C {\n  func b() {}\n}\n",
    false
)]
#[case::prototype(
    "a.js",
    "function A() {}\nA.prototype.b = 1;\n",
    "function A() {}\nA.prototype.b = 1;\nA.prototype.c = 1;\nA.D = class {};\n",
    true
)]
#[case::module_of_ruby(
    "a.rb",
    "module A\n  def b; end\n  class C; end\nend\n",
    "module A\n  def b; end\n  class C\n    def d; end\n  end\nend\n",
    true
)]
#[case::macro_of_ruby("a.rb", "class A\n  def b; end\nend\n", "class A\n  has_many :c\n  def b; end\nend\n", false)]
fn given_new_text_when_it_belongs_to_a_member_then_the_outline_stays(
    #[case] path: &str,
    #[case] before: &str,
    #[case] after: &str,
    #[case] is_same: bool,
) {
    // Given
    let before = map(&[(path, before)]);

    // When
    let after = map(&[(path, after)]);

    // Then
    assert_eq!(class(&after, "A").outline == class(&before, "A").outline, is_same);
}
