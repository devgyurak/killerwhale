//! Which class a name means, by the rules of each language: the relations that come of it, or none.

use kw_classes::{Projects, link, read};
use kw_core::classes::ClassMap;
use rstest::rstest;

type Files<'a> = &'a [(&'a str, &'a str)];

const CORE: (&str, &str) = ("core/Cargo.toml", "[package]\nname = \"shop-core\"\n");
const APP: (&str, &str) = ("app/Cargo.toml", "[package]\nname = \"app\"\n");
/// A package of another language with the same name.
const WEB: (&str, &str) = ("web/package.json", "{\"name\": \"shop_core\"}");
const ORDER_RS: &str = "pub struct Order;";
const ORDER_TS: &str = "export class Order {}";
const ORDER_PY: &str = "class Order:\n    pass\n";
const ORDER_GO: &str = "package shop\n\ntype Order struct{}\n";
const ORDER_CS: &str = "namespace Shop { public class Order {} }";

fn map(files: Files<'_>) -> ClassMap {
    let mut projects = Projects::default();
    for (path, text) in files.iter().filter(|(path, _)| Projects::is_manifest(path)) {
        projects.add(path, text);
    }
    let parsed: Vec<_> = files.iter().filter_map(|(path, text)| read(path, text.as_bytes())).collect();
    link(&parsed.iter().collect::<Vec<_>>(), &projects)
}

fn relations(map: &ClassMap) -> Vec<String> {
    let mut all: Vec<_> = map.relations.iter().map(|it| format!("{} {:?} {}", it.from, it.kind, it.to)).collect();
    all.sort();
    all
}

#[rstest]
#[case::package_of_the_workspace(
    &[CORE, APP, WEB, ("core/src/order.rs", ORDER_RS), ("app/src/cart.rs", "use shop_core::order::Order;\nstruct Cart { order: Order }")],
    &["app/src/cart/Cart Holds core/src/order/Order"]
)]
#[case::package_without_a_use(
    &[CORE, APP, WEB, ("core/src/order.rs", ORDER_RS), ("app/src/cart.rs", "struct Cart { order: shop_core::order::Order }")],
    &["app/src/cart/Cart Holds core/src/order/Order"]
)]
#[case::two_packages_of_one_name(
    &[CORE, ("other/Cargo.toml", "[package]\nname = \"shop-core\"\n"), APP, ("core/src/order.rs", ORDER_RS), ("other/src/order.rs", ORDER_RS), ("app/src/cart.rs", "use shop_core::order::Order;\nstruct Cart { order: Order }")],
    &[]
)]
#[case::path_from_the_crate(
    &[("src/order.rs", ORDER_RS), ("src/pay/cart.rs", "struct Cart { order: crate::order::Order }")],
    &["src/pay/cart/Cart Holds src/order/Order"]
)]
#[case::path_from_the_module_above(
    &[("src/order.rs", ORDER_RS), ("src/pay/cart.rs", "struct Cart { order: super::super::order::Order }")],
    &["src/pay/cart/Cart Holds src/order/Order"]
)]
#[case::program_with_a_folder(
    &[("src/lib.rs", ORDER_RS), ("src/bin/shop/main.rs", ORDER_RS), ("src/bin/shop/cart.rs", "use crate::Order;\nstruct Cart { order: Order }")],
    &["src/bin/shop/cart/Cart Holds src/bin/shop/Order"]
)]
#[case::module_called_like_the_folder_of_programs(
    &[("src/lib.rs", ORDER_RS), ("src/bin.rs", "use crate::Order;\nstruct Cart { order: Order }")],
    &["src/bin/Cart Holds src/Order"]
)]
#[case::test_with_a_folder(
    &[("src/lib.rs", ORDER_RS), ("tests/shop/main.rs", ORDER_RS), ("tests/shop/cart.rs", "use crate::Order;\nstruct Cart { order: Order }")],
    &["tests/shop/cart/Cart Holds tests/shop/Order"]
)]
#[case::use_in_the_module_around(
    &[("src/order.rs", ORDER_RS), ("src/cart.rs", "use crate::order::*;\nmod inner { struct Cart { order: Order } }\nstruct Bag { order: Order }")],
    &["src/cart/Bag Holds src/order/Order"]
)]
fn given_rust_when_a_type_is_named_then_the_right_one_is_meant(#[case] files: Files<'_>, #[case] expected: &[&str]) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

#[rstest]
#[case::default_under_another_name(
    &[("src/order.ts", "export class Line {}\nexport default class Order {}"), ("src/cart.ts", "import Thing from './order';\nclass Cart { thing: Thing }")],
    &["src/cart/Cart Holds src/order/Order"]
)]
#[case::passed_on(
    &[("src/order.ts", ORDER_TS), ("src/index.ts", "export { Order } from './order';"), ("src/cart.ts", "import { Order } from './index';\nclass Cart { order: Order }")],
    &["src/cart/Cart Holds src/order/Order"]
)]
#[case::only_imported_there(
    &[("src/order.ts", ORDER_TS), ("src/index.ts", "import { Order } from './order';"), ("src/cart.ts", "import { Order } from './index';\nclass Cart { order: Order }")],
    &[]
)]
#[case::library_called_like_a_file(
    &[("src/order.ts", ORDER_TS), ("src/cart.ts", "import { Order } from 'order';\nclass Cart { order: Order }")],
    &[]
)]
#[case::path_of_the_project(
    &[("src/pay/order.ts", ORDER_TS), ("src/cart.ts", "import { Order } from 'src/pay/order';\nclass Cart { order: Order }")],
    &["src/cart/Cart Holds src/pay/order/Order"]
)]
fn given_typescript_when_a_class_is_named_then_the_right_one_is_meant(
    #[case] files: Files<'_>,
    #[case] expected: &[&str],
) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

#[rstest]
#[case::module_of_a_package_without_the_package(
    &[("shop/__init__.py", ""), ("shop/order.py", ORDER_PY), ("cart.py", "from order import Order\nclass Cart:\n    order: Order\n")],
    &[]
)]
#[case::package_below_a_folder(
    &[("src/shop/__init__.py", ""), ("src/shop/order.py", ORDER_PY), ("src/cart.py", "from shop.order import Order\nclass Cart:\n    order: Order\n")],
    &["src/cart/Cart Holds src/shop/order/Order"]
)]
#[case::program_next_to_another(
    &[("a/order.py", ORDER_PY), ("b/order.py", ORDER_PY), ("b/cart.py", "from order import Order\nclass Cart:\n    order: Order\n")],
    &["b/cart/Cart Holds b/order/Order"]
)]
#[case::two_programs_elsewhere(
    &[("a/order.py", ORDER_PY), ("b/order.py", ORDER_PY), ("c/cart.py", "from order import Order\nclass Cart:\n    order: Order\n")],
    &[]
)]
#[case::later_import(
    &[("a.py", ORDER_PY), ("b.py", ORDER_PY), ("cart.py", "from a import Order\nfrom b import Order\nclass Cart:\n    order: Order\n")],
    &["cart/Cart Holds b/Order"]
)]
#[case::class_in_the_class(
    &[("shop.py", "class Order:\n    pass\nclass Shop:\n    class Order:\n        pass\n    held: Order\n    def add(self, order: Order):\n        pass\n")],
    &["shop/Shop Holds shop/Shop/Order", "shop/Shop Uses shop/Order"]
)]
fn given_python_when_a_class_is_named_then_the_right_one_is_meant(#[case] files: Files<'_>, #[case] expected: &[&str]) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

const MODULE: (&str, &str) = ("go.mod", "module example.com/app\n");

#[rstest]
#[case::package_called_unlike_its_folder(
    &[MODULE, ("order-lib/a_test.go", "package shop_test\n"), ("order-lib/order.go", ORDER_GO), ("cart/cart.go", "package cart\n\nimport \"example.com/app/order-lib\"\n\ntype Cart struct { order shop.Order }\n")],
    &["cart/Cart Holds order-lib/Order"]
)]
#[case::package_at_the_root(
    &[MODULE, ("order.go", ORDER_GO), ("cart/cart.go", "package cart\n\nimport shop \"example.com/app\"\n\ntype Cart struct { order shop.Order }\n")],
    &["cart/Cart Holds Order"]
)]
#[case::package_of_another_module(
    &[MODULE, ("order/order.go", ORDER_GO), ("cart/cart.go", "package cart\n\nimport \"example.com/other/order\"\n\ntype Cart struct { order order.Order }\n")],
    &[]
)]
fn given_go_when_a_type_is_named_then_the_right_one_is_meant(#[case] files: Files<'_>, #[case] expected: &[&str]) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

#[rstest]
#[case::using_in_one_namespace(
    &[("Order.cs", ORDER_CS), ("Cart.cs", "namespace A { using Shop; class Cart { Order order; } }\nnamespace B { class Bag { Order order; } }")],
    &["A/Cart Holds Shop/Order"]
)]
#[case::using_around_a_namespace(
    &[("Order.cs", ORDER_CS), ("Cart.cs", "namespace A { using Shop; namespace B { class Cart { Order order; } } }")],
    &["A/B/Cart Holds Shop/Order"]
)]
#[case::using_for_all_files_of_the_project(
    &[("app/Order.cs", ORDER_CS), ("app/Usings.cs", "global using Shop;"), ("app/pay/Cart.cs", "namespace A { class Cart { Order order; } }"), ("apptests/Bag.cs", "namespace B { class Bag { Order order; } }")],
    &["A/Cart Holds Shop/Order"]
)]
#[case::using_of_another_file(
    &[("Order.cs", ORDER_CS), ("Usings.cs", "using Shop;"), ("Cart.cs", "namespace A { class Cart { Order order; } }")],
    &[]
)]
#[case::full_name(
    &[("Order.cs", ORDER_CS), ("Cart.cs", "namespace A { class Cart { Shop.Order order; } }")],
    &["A/Cart Holds Shop/Order"]
)]
#[case::same_name_in_two_programs(
    &[("a/Order.java", "class Order {}"), ("a/Cart.java", "class Cart {}\nclass Order {}"), ("b/Bag.java", "class Bag { Order order; }\nclass Order {}")],
    &["Bag Holds Order@b/Bag.java"]
)]
#[case::name_of_a_parameter(
    &[("Order.java", "class Order {}"), ("Box.java", "class Box<Order> { Order content; }")],
    &[]
)]
#[case::other_name_in_two_programs(
    &[("a.cpp", "namespace shop { struct Order {}; using Item = Order; struct Cart { Item item; }; }"), ("b.cpp", "namespace shop { struct Line {}; using Item = Line; struct Bag { Item item; }; }")],
    &["shop/Bag Holds shop/Line", "shop/Cart Holds shop/Order"]
)]
fn given_namespaces_when_a_class_is_named_then_the_right_one_is_meant(
    #[case] files: Files<'_>,
    #[case] expected: &[&str],
) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

fn ids(map: &ClassMap) -> Vec<&str> {
    map.classes.iter().map(|class| class.id.as_str()).filter(|id| !id.starts_with("file:")).collect()
}

#[rstest]
#[case::parts(&[("a/Order.cs", "partial class Order {}"), ("b/Order.cs", "partial class Order {}")], &["Order"])]
#[case::part_and_whole(&[("a/Order.cs", "partial class Order {}"), ("b/Order.cs", "class Order {}")], &["Order@a/Order.cs", "Order@b/Order.cs"])]
#[case::one_for_each_platform(&[("src/order.rs", "#[cfg(unix)]\nstruct Order;\n#[cfg(windows)]\nstruct Order;\n")], &["src/order/Order"])]
fn given_class_that_is_written_twice_when_reading_then_only_parts_of_one_are_joined(
    #[case] files: Files<'_>,
    #[case] expected: &[&str],
) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(ids(&map), expected);
}

#[test]
fn given_cpp_methods_written_outside_of_the_class_when_reading_then_each_joins_its_own_overload() {
    // Given
    let header = "struct Cart {\n  void add(int count);\n  void add(Line line);\n  void clear();\n};\n";
    let source = "void Cart::add(Line line) {\n}\nvoid Cart::clear() {\n}\nvoid Cart::add(double part) {\n}\nvoid Cart::sum() {}\n";

    // When
    let map = map(&[("cart.h", header), ("cart.cpp", source)]);

    // Then
    let cart = map.classes.iter().find(|class| class.id == "Cart").unwrap();
    let members: Vec<_> = cart.members.iter().map(|own| (own.signature(), own.places.len())).collect();
    let expected = [
        ("add(int): void", 1),
        ("add(Line): void", 2),
        ("clear(): void", 2),
        ("add(double): void", 1),
        ("sum(): void", 1),
    ];
    assert_eq!(members, expected.map(|(signature, places)| (signature.to_owned(), places)));
}

#[test]
fn given_file_when_reading_then_it_is_shown_with_all_of_its_lines() {
    // Given
    let files = [("src/lib.rs", "pub fn a() {}\n\npub fn b() {}\n")];

    // When
    let map = map(&files);

    // Then
    assert_eq!((map.classes[0].places[0].first, map.classes[0].places[0].last), (1, 3));
}
