//! Which class a name means, by the rules of each language: the relations that come of it, or none.

use kw_classes::{Projects, link, read};
use kw_core::classes::{Change, ClassKind, ClassMap, compare};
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
    let sources = files.iter().filter(|(path, _)| !Projects::is_manifest(path));
    let parsed: Vec<_> = sources.filter_map(|(path, text)| read(path, text.as_bytes())).collect();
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
#[case::imported_and_passed_on(
    &[("src/order.ts", ORDER_TS), ("src/index.ts", "export { Order };\nimport { Order } from './order';"), ("src/cart.ts", "import { Order } from './index';\nclass Cart { order: Order }")],
    &["src/cart/Cart Holds src/order/Order"]
)]
#[case::imported_under_another_name_and_passed_on(
    &[("src/order.ts", ORDER_TS), ("src/index.ts", "import type { Order as Sale } from './order';\nexport type { Sale };"), ("src/cart.ts", "import { Sale } from './index';\nclass Cart { order: Sale }")],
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
#[case::default_that_is_passed_on(
    &[("Order/Order.ts", "export default class Order {}"), ("Order/index.ts", "export { default } from './Order';"), ("cart.ts", "import Order from './Order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds Order/Order/Order"]
)]
#[case::default_beside_what_is_built_from_it(
    &[("order.js", "class Order {}\nexports.default = Order;"), ("order.ts", "export default class Order {}"), ("cart.ts", "import Order from './order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::default_beside_a_module(
    &[("order.js", "module.exports = class Order {};"), ("order.ts", "export default class Order {}"), ("cart.ts", "import Order from './order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::other_name_beside_what_is_built_from_it(
    &[("order.js", "class Line {}\nexports.Order = Line;"), ("order.ts", "export class Line {}\nexport type Order = Line | null;"), ("cart.ts", "import { Order } from './order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Line"]
)]
#[case::path_of_the_project_that_is_built_as_well(
    &[("dist/models/order.js", "exports.Order = class Order {};"), ("src/models/order.ts", ORDER_TS), ("test/cart.ts", "import { Order } from '@/models/order';\nclass Cart { order: Order }")],
    &["test/cart/Cart Holds src/models/order/Order"]
)]
#[case::javascript_with_types_beside_it(
    &[("order.js", "class Order {}\nmodule.exports = Order;"), ("order.d.ts", "declare class Order {}\nexport = Order;"), ("cart.js", "const Order = require('./order');\nclass Cart extends Order {}")],
    &["cart/Cart Extends order/Order"]
)]
#[case::javascript_with_types_as_a_whole_beside_it(
    &[("order.js", "class Order {}\nmodule.exports = Order;"), ("order.d.ts", "declare class Order {}\nexport = Order;"), ("cart.js", "import Order from './order';\nclass Cart extends Order {}")],
    &["cart/Cart Extends order/Order"]
)]
#[case::javascript_with_types_that_say_nothing(
    &[("order.js", "export default class Order {}"), ("order.d.ts", "export {};"), ("cart.ts", "import Order from './order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::types_as_a_whole(
    &[("order.ts", "class Order {}\nexport = Order;"), ("cart.ts", "import Order from './order';\nclass Cart { order: Order }"), ("bag.ts", "import Order = require('./order');\nclass Bag { order: Order }")],
    &["bag/Bag Holds order/Order", "cart/Cart Holds order/Order"]
)]
#[case::class_as_a_whole(
    &[("order.ts", "export = class Order {};"), ("cart.ts", "import Own = require('./order');\nclass Cart { order: Own }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::class_without_a_name_as_a_whole(
    &[("order.ts", "export = class {};"), ("cart.ts", "import Order = require('./order');\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/default"]
)]
#[case::class_without_a_name(
    &[("order.ts", "export default class {}"), ("cart.ts", "import Order from './order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/default"]
)]
#[case::name_only_in_javascript(
    &[("order.js", "export class Order {}"), ("order.d.ts", "export {};"), ("cart.ts", "import { Order } from './order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::name_that_types_pass_on_beside_a_bundle(
    &[("src/index.js", "class Order {}\nexport { Order };"), ("src/index.ts", "export { Order } from './order';"), ("src/order.ts", ORDER_TS), ("cart.ts", "import { Order } from './src';\nclass Cart { order: Order }")],
    &["cart/Cart Holds src/order/Order"]
)]
#[case::name_that_types_have_from_elsewhere_beside_a_bundle(
    &[("index.js", "class Order {}\nexport { Order };"), ("index.d.ts", "export { Order } from 'orm';"), ("cart.ts", "import { Order } from './index';\nclass Cart { order: Order }")],
    &[]
)]
#[case::everything_that_types_have_from_elsewhere_beside_a_bundle(
    &[("index.js", "class Order {}\nexport { Order };"), ("index.ts", "export * from './more';"), ("more.ts", "export * from '@shop/core';"), ("cart.ts", "import { Order } from './index';\nclass Cart { order: Order }")],
    &[]
)]
#[case::two_files_of_javascript_beside_types(
    &[("order.d.ts", "export {};"), ("order.cjs", "exports.Order = class Order {};"), ("order.mjs", "export class Order {}"), ("cart.ts", "import { Order } from './order';\nclass Cart { order: Order }")],
    &[]
)]
#[case::name_that_javascript_keeps_from_its_types(
    &[("order.js", "class Event {}\nexport class Cart {}"), ("order.d.ts", "export declare class Cart { last: Event }")],
    &[]
)]
#[case::javascript_that_typescript_requires(
    &[("order.js", "module.exports = class Order {};"), ("cart.ts", "import Order = require('./order');\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::types_with_all_of_their_ending(
    &[("order.d.ts", "export default class Order {}"), ("cart.ts", "import Order from './order.d.ts';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::types_of_a_module(
    &[("order.d.mts", "export default class Order {}"), ("cart.ts", "import Order from './order.mjs';\nclass Cart { order: Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::exports_of_another_module(
    &[("order.js", "module.exports = { Order: class Order {} };"), ("index.js", "class Line {}\nObject.assign(module.exports, require('./order'), { Line });"), ("cart.js", "const { Order, Line } = require('./index');\nclass Cart extends Order { line = new Line(); }")],
    &["cart/Cart Extends order/Order", "cart/Cart Holds Line"]
)]
#[case::folder_with_the_name_of_the_package(
    &[("package.json", "{\"name\": \"app\"}"), ("app/order.js", "module.exports = class Order {};"), ("cart.js", "const Order = require('app/order');\nclass Cart extends Order {}")],
    &["cart/Cart Extends app/order/Order"]
)]
#[case::module_right_where_it_is_extended(
    &[("order.js", "module.exports = class Order {};"), ("line.js", "exports.Line = class {};"), ("cart.js", "class Cart extends require('./order') {}\nclass Row extends require('./line').Line {}")],
    &["cart/Cart Extends order/Order", "cart/Row Extends line/Line"]
)]
#[case::file_that_a_package_names(
    &[("shop/package.json", "{\"name\": \"shop\", \"main\": \"./lib/order.js\"}"), ("shop/lib/order.js", "module.exports = class Order {};"), ("shop/index.js", "module.exports = class Old {};"), ("cart.js", "const Order = require('shop');\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/lib/order/Order"]
)]
#[case::package_that_names_its_file_in_exports(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\".\": {\"types\": \"./x.d.ts\", \"import\": \"./lib/order.js\"}}}"), ("shop/lib/order.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/lib/order/Order"]
)]
#[case::two_packages_of_one_name(
    &[("a/package.json", "{\"name\": \"shop\"}"), ("b/package.json", "{\"name\": \"shop\"}"), ("a/index.js", "export class Order {}"), ("b/index.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop';\nclass Cart extends Order {}")],
    &[]
)]
#[case::two_packages_of_one_name_and_one_is_empty(
    &[("a/package.json", "{\"name\": \"shop\"}"), ("b/package.json", "{\"name\": \"shop\"}"), ("b/index.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop';\nclass Cart extends Order {}")],
    &["cart/Cart Extends b/Order"]
)]
#[case::package_with_the_longest_name(
    &[("a/package.json", "{\"name\": \"@shop\"}"), ("b/package.json", "{\"name\": \"@shop/core\"}"), ("a/core/index.js", "export class Order {}"), ("b/index.js", "export class Order {}"), ("cart.js", "import { Order } from '@shop/core';\nclass Cart extends Order {}")],
    &["cart/Cart Extends b/Order"]
)]
#[case::package_with_a_file_that_is_still_to_be_built(
    &[("shop/package.json", "{\"name\": \"shop\", \"main\": \"lib/order.js\", \"exports\": {\".\": {\"import\": \"./dist/index.mjs\"}}}"), ("shop/lib/order.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/lib/order/Order"]
)]
#[case::copy_of_a_package_for_a_test(
    &[("packages/a/package.json", "{\"name\": \"shop\"}"), ("test/a/package.json", "{\"name\": \"shop\"}"), ("packages/a/index.js", "export class Order {}"), ("test/a/index.js", "export class Order {}"), ("packages/b/cart.js", "import { Order } from 'shop';\nclass Cart extends Order {}")],
    &["packages/b/cart/Cart Extends packages/a/Order"]
)]
#[case::part_of_a_package_at_another_place(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": \"./lib/real.js\"}}"), ("shop/order.js", "export class Order {}"), ("shop/lib/real.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop/order';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/lib/real/Order"]
)]
#[case::part_of_a_package_by_a_pattern(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./*\": {\"default\": \"./lib/*.js\"}, \"./old/*\": null}}"), ("shop/order.js", "export class Order {}"), ("shop/lib/order.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop/order.js';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/lib/order/Order"]
)]
#[case::own_class_with_the_name_of_what_it_gives(
    &[("index.js", "class Base {}\nexport { Real as Base } from './real.js';\nclass Own extends Base {}"), ("real.js", "export class Real {}"), ("cart.js", "import { Base } from './index.js';\nclass Cart extends Base {}")],
    &["Own Extends Base", "cart/Cart Extends real/Real"]
)]
#[case::two_parts_that_only_end_differently(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": \"./client.js\", \"./order.js\": \"./server.js\"}}"), ("shop/client.js", "export class Order {}"), ("shop/server.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop/order.js';\nclass Cart extends Order {}"), ("bag.js", "import { Order } from 'shop/order';\nclass Bag extends Order {}")],
    &["bag/Bag Extends shop/client/Order", "cart/Cart Extends shop/server/Order"]
)]
#[case::two_folders_that_only_end_differently(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./*\": \"./client/*.js\", \"./*.js\": \"./server/*.js\"}}"), ("shop/client/order.js", "export class Order {}"), ("shop/server/order.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop/order.js';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/server/order/Order"]
)]
#[case::package_that_forbids_itself(
    &[("shop/package.json", "{\"name\": \"shop\", \"main\": \"main.js\", \"exports\": {\".\": null, \"./order\": \"./main.js\"}}"), ("shop/main.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop';\nclass Cart extends Order {}")],
    &[]
)]
#[case::package_with_the_ending_of_a_file(
    &[("shop/package.json", "{\"name\": \"shop.js\", \"main\": \"main.js\"}"), ("shop/main.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop.js';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/main/Order"]
)]
#[case::part_that_a_package_keeps(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./*\": \"./*.js\", \"./own/*\": null}}"), ("shop/own/order.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop/own/order';\nclass Cart extends Order {}")],
    &[]
)]
#[case::part_that_a_package_keeps_from_one_form_deeper_inside(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": {\"node\": {\"require\": null, \"import\": \"./order.mjs\"}}}}"), ("shop/order.mjs", "export class Order {}"), ("cart.js", "const { Order } = require('shop/order');\nclass Cart extends Order {}"), ("bag.js", "import { Order } from 'shop/order';\nclass Bag extends Order {}")],
    &["bag/Bag Extends shop/order/Order"]
)]
#[case::package_whose_condition_for_the_other_form_does_not_count(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"node\": {\"import\": \"./order.mjs\"}, \"default\": null}}"), ("shop/order.mjs", "export class Order {}"), ("cart.js", "const { Order } = require('shop');\nclass Cart extends Order {}"), ("bag.js", "import { Order } from 'shop';\nclass Bag extends Order {}")],
    &["bag/Bag Extends shop/order/Order"]
)]
#[case::package_whose_first_condition_that_fits_counts(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"default\": \"./new.mjs\", \"require\": \"./old.js\"}}"), ("shop/new.mjs", "export class Order {}"), ("shop/old.js", "exports.Order = class Order {};"), ("cart.js", "const { Order } = require('shop');\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/new/Order"]
)]
#[case::package_with_nothing_but_types(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\".\": {\"types\": \"./index.d.ts\", \"default\": null}}}"), ("shop/index.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &["i/I Extends shop/Base"]
)]
#[case::package_with_types_that_forbids_one_form(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"types\": \"./index.d.ts\", \"import\": null, \"require\": \"./x.js\"}}"), ("shop/index.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &["i/I Extends shop/Base"]
)]
#[case::package_with_types_after_what_it_forbids(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"import\": null, \"types\": \"./index.d.ts\"}}"), ("shop/index.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &["i/I Extends shop/Base"]
)]
#[case::package_that_gives_no_parts_but_types(
    &[("shop/package.json", "{\"name\": \"shop\", \"types\": \"./index.d.ts\", \"exports\": null}"), ("shop/index.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &["i/I Extends shop/Base"]
)]
#[case::package_with_types_for_each_form_when_importing(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"require\": {\"types\": \"./old.d.ts\"}, \"import\": {\"types\": \"./new.d.ts\"}}}"), ("shop/old.d.ts", "export declare class Base {}"), ("shop/new.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &["i/I Extends shop/new/Base"]
)]
#[case::package_with_types_for_each_form_when_requiring(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"require\": {\"types\": \"./old.d.ts\"}, \"import\": {\"types\": \"./new.d.ts\"}}}"), ("shop/old.d.ts", "export declare class Base {}"), ("shop/new.d.ts", "export declare class Base {}"), ("i.ts", "import shop = require('shop');\nexport class I extends shop.Base {}")],
    &["i/I Extends shop/old/Base"]
)]
#[case::package_with_types_for_the_browser(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"browser\": {\"types\": \"./old.d.ts\"}, \"default\": {\"types\": \"./new.d.ts\"}}}"), ("shop/old.d.ts", "export declare class Base {}"), ("shop/new.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &["i/I Extends shop/new/Base"]
)]
#[case::package_with_types_only_for_the_other_form(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"import\": null, \"require\": {\"types\": \"./old.d.ts\"}}}"), ("shop/old.d.ts", "export declare class Base {}"), ("shop/new.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &[]
)]
#[case::package_with_types_in_a_list(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": [{\"types\": \"./new.d.ts\", \"default\": null}]}"), ("shop/old.d.ts", "export declare class Base {}"), ("shop/new.d.ts", "export declare class Base {}"), ("i.ts", "import { Base } from 'shop';\nexport class I extends Base {}")],
    &["i/I Extends shop/new/Base"]
)]
#[case::package_that_gives_no_parts_but_a_file(
    &[("shop/package.json", "{\"name\": \"shop\", \"main\": \"./old.js\", \"exports\": null}"), ("shop/old.js", "exports.Order = class Order {};"), ("cart.js", "const { Order } = require('shop');\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/old/Order"]
)]
#[case::package_that_keeps_itself_from_one_form(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"require\": null, \"import\": \"./order.mjs\"}}"), ("shop/order.mjs", "export class Order {}"), ("cart.js", "const { Order } = require('shop');\nclass Cart extends Order {}"), ("bag.js", "import { Order } from 'shop';\nclass Bag extends Order {}")],
    &["bag/Bag Extends shop/order/Order"]
)]
#[case::beside_the_class_that_a_module_is_with_a_value_that_nobody_knows(
    &[("api.js", "class Child {}\nconst makeChild = () => class Real {};\nmodule.exports = class Api {};\nmodule.exports.Child = makeChild();"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Child {}")],
    &[]
)]
#[case::beside_the_class_that_a_module_is_with_a_function_that_is_no_class(
    &[("api.js", "class Child {}\nmodule.exports = class Api {};\nmodule.exports.Child = function () { return new Child(); };"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Child {}")],
    &[]
)]
#[case::beside_the_class_that_a_module_is_in_an_object(
    &[("api.js", "module.exports = class Api {};\nObject.assign(module.exports, { Child: class Child {} });"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Child {}")],
    &["cart/Cart Extends api/Child"]
)]
#[case::beside_the_class_that_a_module_is_with_a_name_of_its_own(
    &[("api.js", "module.exports = class Api {};\nconst Own = module.exports.Child = class {};"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Child {}")],
    &["cart/Cart Extends api/Own"]
)]
#[case::beside_the_class_that_a_module_is_but_only_for_itself(
    &[("api.js", "class Child {}\nmodule.exports = class Api { static Child = class Real {} };"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Child {}")],
    &[]
)]
#[case::beside_the_class_that_a_module_is_by_what_it_calls_itself(
    &[("api.js", "module.exports = class Api {};"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Api {}")],
    &[]
)]
#[case::the_class_that_a_module_is_once_more_by_name(
    &[("api.js", "class Api {}\nmodule.exports = Api;\nmodule.exports.Api = module.exports;"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Api {}"), ("bag.js", "const { Api } = require('./api');\nclass Bag extends Api {}")],
    &["bag/Bag Extends api/Api", "cart/Cart Extends api/Api"]
)]
#[case::the_class_that_a_module_is_once_more_by_the_name_of_another(
    &[("api.js", "class Api {}\nclass Own {}\nmodule.exports = Own;\nmodule.exports.Api = module.exports;"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Api {}")],
    &["cart/Cart Extends api/Own"]
)]
#[case::the_object_that_a_module_was_before_by_name(
    &[("api.js", "module.exports = class Api {};\nmodule.exports.Base = exports;"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Base {}")],
    &[]
)]
#[case::the_class_that_a_module_is_under_both_names(
    &[("api.js", "class Api {}\nexports = module.exports = Api;\nexports.Base = exports;"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Base {}")],
    &["cart/Cart Extends api/Api"]
)]
#[case::the_class_that_a_module_is_as_its_default(
    &[("api.js", "module.exports = class Api {};\nmodule.exports.default = module.exports;"), ("cart.js", "const api = require('./api');\nclass Cart extends api.default {}"), ("bag.js", "import Api from './api.js';\nclass Bag extends Api {}"), ("box.js", "const Api = require('./api');\nclass Box extends Api {}"), ("can.js", "const { default: Api } = require('./api');\nclass Can extends Api {}")],
    &["bag/Bag Extends api/Api", "box/Box Extends api/Api", "can/Can Extends api/Api", "cart/Cart Extends api/Api"]
)]
#[case::the_class_that_a_module_is_beside_another_one_as_its_default(
    &[("api.js", "class Api {}\nclass Other {}\nApi.default = Other;\nmodule.exports = Api;"), ("bag.js", "import Base from './api.js';\nclass Bag extends Base {}"), ("can.js", "const { default: Base } = require('./api');\nclass Can extends Base {}"), ("cart.js", "const api = require('./api');\nclass Cart extends api.default {}")],
    &["bag/Bag Extends api/Api", "can/Can Extends api/Other", "cart/Cart Extends api/Other"]
)]
#[case::another_class_that_exports_is_by_name(
    &[("api.js", "class Api {}\nclass Other {}\nexports = Other;\nmodule.exports = Api;\nmodule.exports.Base = exports;"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Base {}")],
    &[]
)]
#[case::a_class_without_a_name_in_place_of_another(
    &[("api.js", "class Api {}\nclass Old {}\nApi.Child = Old;\nApi.Child = class {};\nmodule.exports = Api;"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}")],
    &["cart/Cart Extends api/Api/Child"]
)]
#[case::a_class_with_decorators_as_a_compiler_writes_it(
    &[("api.js", "let Own = class Own {};\nexports.Kid = Own;\nexports.Kid = Own = __decorate([dec], Own);"), ("cart.js", "const { Kid } = require('./api');\nclass Cart extends Kid {}")],
    &["cart/Cart Extends api/Own"]
)]
#[case::a_class_that_something_is_done_to_afterwards(
    &[("api.js", "class Child {}\nclass Real {}\nmodule.exports = {};\nmodule.exports.Child = Real;\nmodule.exports.Child = wrap(Real);"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}")],
    &["cart/Cart Extends api/Real"]
)]
#[case::a_class_of_the_module_that_something_is_done_to_afterwards(
    &[("api.js", "class Api {}\nclass Own {}\nmodule.exports = Api;\nApi.Child = Own;\nApi.Child = wrap(Own);"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}")],
    &["cart/Cart Extends api/Own"]
)]
#[case::a_class_of_the_same_name_in_place_of_another(
    &[("api.js", "class Old {}\nexports.Child = Old;\nexports.Child = class Child {};"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}")],
    &["cart/Cart Extends api/Child"]
)]
#[case::the_module_that_is_what_exports_is(
    &[("api.js", "class Api {}\nclass Child {}\nexports = Api;\nmodule.exports = exports;\nexports.Child = exports;"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}")],
    &[]
)]
#[case::a_class_given_by_its_own_name_by_way_of_another(
    &[("api.js", "class Api {}\nconst out = module.exports = Api;\nout.Api = Api;"), ("cart.js", "const { Api } = require('./api');\nclass Cart extends Api {}"), ("bag.js", "import { Api } from './api.js';\nclass Bag extends Api {}")],
    &["bag/Bag Extends api/Api", "cart/Cart Extends api/Api"]
)]
#[case::a_class_given_by_its_own_name_in_quotes(
    &[("api.js", "class Api {}\nmodule.exports = Api;\nmodule.exports['Api'] = Api;"), ("cart.js", "const { Api } = require('./api');\nclass Cart extends Api {}"), ("bag.js", "import { Api } from './api.js';\nclass Bag extends Api {}")],
    &["bag/Bag Extends api/Api", "cart/Cart Extends api/Api"]
)]
// As tsc writes it for `module.exports = Api; module.exports.Api = Api;`.
#[case::a_class_given_by_its_own_name_in_a_declaration(
    &[("api.d.ts", "export = Api;\ndeclare class Api { n: number; }\ndeclare namespace Api { export { Api }; }"), ("cart.ts", "import { Api } from './api';\nexport class Cart extends Api {}")],
    &["cart/Cart Extends api/Api"]
)]
#[case::taken_out_of_the_class_that_a_module_is(
    &[("api.js", "class Api {}\nclass Child {}\nclass Other {}\nApi.Child = Child;\nmodule.exports = Api;\nmodule.exports.Other = Other;"), ("cart.js", "const { Child, Other } = require('./api');\nclass Cart extends Child {}\nclass Bag extends Other {}")],
    &["cart/Bag Extends api/Other", "cart/Cart Extends api/Child"]
)]
#[case::taken_out_of_an_object_with_a_name(
    &[("api.js", "class Child {}\nconst api = { Child, go() {} };\nmodule.exports = api;"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}"), ("bag.js", "import { Child } from './api.js';\nclass Bag extends Child {}")],
    &["bag/Bag Extends api/Child", "cart/Cart Extends api/Child"]
)]
#[case::taken_out_of_an_object_that_is_filled_later(
    &[("api.js", "class Child {}\nconst internals = module.exports = {};\ninternals.Child = Child;"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}"), ("bag.js", "import { Child } from './api.js';\nclass Bag extends Child {}")],
    &["bag/Bag Extends api/Child", "cart/Cart Extends api/Child"]
)]
#[case::taken_out_of_a_function_that_a_module_is(
    &[("api.js", "class Child {}\nfunction make() {}\nmake.Child = Child;\nmodule.exports = make;"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}"), ("bag.js", "import { Child } from './api.js';\nclass Bag extends Child {}")],
    &["bag/Bag Extends api/Child", "cart/Cart Extends api/Child"]
)]
#[case::taken_out_of_a_class_that_gets_more_in_another_way(
    &[("api.js", "class Child {}\nclass Api {}\nObject.assign(Api, { Child });\nmodule.exports = Api;"), ("cart.js", "const { Child } = require('./api');\nclass Cart extends Child {}"), ("bag.js", "import { Child } from './api.js';\nclass Bag extends Child {}")],
    &["bag/Bag Extends api/Child", "cart/Cart Extends api/Child"]
)]
#[case::taken_out_of_an_object_that_a_module_of_typescript_is(
    &[("api.ts", "class Child {}\nconst shop = { Child };\nexport = shop;"), ("cart.ts", "import { Child } from './api';\nexport class Cart extends Child {}")],
    &["cart/Cart Extends api/Child"]
)]
#[case::beside_the_class_that_a_module_is_by_the_name_of_that_class(
    &[("api.js", "class Api {}\nclass Real {}\nclass Child {}\nApi.Child = Real;\nmodule.exports = Api;"), ("cart.js", "const api = require('./api');\nconst { Child } = api;\nclass Cart extends api.Child {}\nclass Bag extends require('./api').Child {}")],
    &["cart/Bag Extends api/Real", "cart/Cart Extends api/Real"]
)]
#[case::taken_out_of_an_object_that_a_module_is(
    &[("api.js", "class Api {}\nmodule.exports = { Api, Own: class {} };"), ("cart.js", "const { Api, Own } = require('./api');\nclass Cart extends Api {}\nclass Bag extends Own {}")],
    &["cart/Bag Extends api/Own", "cart/Cart Extends api/Api"]
)]
#[case::package_that_has_no_file_for_one_form(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"import\": [], \"default\": \"./old.js\"}}"), ("shop/old.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop';\nclass Cart extends Order {}")],
    &[]
)]
#[case::part_that_a_package_keeps_from_one_form(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": {\"require\": null, \"import\": \"./order.mjs\"}}}"), ("shop/order.mjs", "export class Order {}"), ("cart.js", "const { Order } = require('shop/order');\nclass Cart extends Order {}"), ("bag.js", "import { Order } from 'shop/order';\nclass Bag extends Order {}")],
    &["bag/Bag Extends shop/order/Order"]
)]
#[case::beside_the_class_that_a_module_is(
    &[("api.js", "module.exports = class Api {};\nmodule.exports.Child = class Child {};"), ("cart.js", "const api = require('./api');\nclass Cart extends api.Child {}\nclass Bag extends api {}")],
    &["cart/Bag Extends api/Api", "cart/Cart Extends api/Child"]
)]
#[case::part_that_a_package_says_nothing_about(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\".\": \"./src/index.ts\"}}"), ("shop/src/order.ts", ORDER_TS), ("cart.ts", "import { Order } from 'shop/src/order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds shop/src/order/Order"]
)]
#[case::part_of_a_package_in_a_list(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": [\"./src/real.ts\"]}}"), ("shop/src/real.ts", ORDER_TS), ("cart.ts", "import { Order } from 'shop/order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds shop/src/real/Order"]
)]
#[case::part_of_a_package_under_another_condition(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": {\"types\": \"./lib/real.d.ts\", \"bun\": \"./dist/order.js\"}}}"), ("shop/lib/real.d.ts", "export declare class Order {}"), ("shop/order.ts", ORDER_TS), ("cart.ts", "import { Order } from 'shop/order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds shop/lib/real/Order"]
)]
#[case::folder_of_a_package_at_another_place(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./lib/\": \"./src/\"}}"), ("shop/src/order.ts", ORDER_TS), ("cart.ts", "import { Order } from 'shop/lib/order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds shop/src/order/Order"]
)]
#[case::pattern_with_two_places_for_the_name(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./*\": \"./src/*/*.ts\"}}"), ("shop/src/order/order.ts", ORDER_TS), ("cart.ts", "import { Order } from 'shop/order';\nclass Cart { order: Order }")],
    &["cart/Cart Holds shop/src/order/order/Order"]
)]
#[case::part_of_a_package_that_is_built_later(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": \"./dist/order.js\"}}"), ("shop/src/order.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop/order';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/src/order/Order"]
)]
#[case::built_only_in_part(
    &[("shop/package.json", "{\"name\": \"shop\", \"exports\": {\"./order\": \"./dist/index.js\"}}"), ("shop/dist/other.js", "export class Other {}"), ("shop/src/order.js", "export class Order {}"), ("cart.js", "import { Order } from 'shop/order';\nclass Cart extends Order {}")],
    &["cart/Cart Extends shop/src/order/Order"]
)]
#[case::constant_with_a_class_in_typescript(
    &[("order.ts", "export const Order = class { pay() {} };"), ("cart.ts", "import { Order } from './order';\nclass Cart extends Order {}")],
    &["cart/Cart Extends order/Order"]
)]
#[case::default_beside_types_that_pass_on_a_package(
    &[("index.ts", "export * from '@far/away';"), ("index.js", "export default class Order {}"), ("cart.ts", "import Order from './index';\nclass Cart { order: Order }")],
    &["cart/Cart Holds Order"]
)]
#[case::file_of_a_package_that_is_built_from_types(
    &[("shop/package.json", "{\"name\": \"shop\", \"main\": \"lib/index.js\"}"), ("shop/lib/index.js", "export class Order {}"), ("shop/src/index.ts", "export class Order {}"), ("cart.ts", "import { Order } from 'shop';\nclass Cart { order: Order }")],
    &["cart/Cart Holds shop/src/Order"]
)]
#[case::imported_and_used_and_exported_again(
    &[("order.ts", ORDER_TS), ("cart.ts", "import { Order } from './order';\nexport { Order };\nexport class Cart { order: Order }\nexport class Sub extends Order {}")],
    &["cart/Cart Holds order/Order", "cart/Sub Extends order/Order"]
)]
#[case::module_that_is_imported_and_exported_again(
    &[("order.ts", ORDER_TS), ("cart.ts", "import * as all from './order';\nexport { all };\nexport class Cart { order: all.Order }")],
    &["cart/Cart Holds order/Order"]
)]
#[case::types_before_what_the_file_beside_them_gives_on(
    &[("order.js", "export { Order } from './impl.js';"), ("order.d.ts", "export declare class Order {}"), ("impl.js", "export class Order {}"), ("cart.js", "import { Order } from './order.js';\nclass Cart extends Order {}")],
    &["cart/Cart Extends order/Order"]
)]
#[case::own_class_beside_one_of_a_package_that_is_given_on(
    &[("order.ts", "class Order {}\nexport { Order } from 'orm';"), ("cart.ts", "import { Order } from './order';\nclass Cart extends Order {}")],
    &[]
)]
#[case::given_on_without_a_name_in_the_file_itself(
    &[("error.js", "module.exports = class ShopError {};"), ("index.js", "exports.Error = require('./error');\nclass NotFound extends Error {}\nexports.NotFound = NotFound;")],
    &[]
)]
#[case::own_class_beside_one_that_is_given_on(
    &[("order.js", "exports.Order = class Order {};"), ("index.js", "class Order {}\nmodule.exports.Order = require('./order').Order;\nclass Sub extends Order {}")],
    &["Sub Extends Order"]
)]
#[case::required_class_beside_another_one_that_is_given_on(
    &[("base.js", "exports.Order = class Order {};"), ("order.js", "module.exports = class Order {};"), ("index.js", "const { Order } = require('./base');\nexports.Order = require('./order');\nclass Sub extends Order {}")],
    &["Sub Extends base/Order"]
)]
#[case::outermost_folder(
    &[("index.js", "module.exports = class Order {};"), ("test/cart.js", "const Order = require('../');\nclass Cart extends Order {}")],
    &["test/cart/Cart Extends Order"]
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

/// Files that all lead to each other. Following every way through them would not end within a lifetime.
fn circle(file: impl Fn(usize, &[usize]) -> (String, String)) -> Vec<(String, String)> {
    let others = |own: usize| (0..12).filter(|other| *other != own).collect::<Vec<_>>();
    (0..12).map(|own| file(own, &others(own))).collect()
}

fn named(prefix: &str, others: &[usize], separator: &str) -> String {
    others.iter().map(|other| format!("{prefix}{other}")).collect::<Vec<_>>().join(separator)
}

#[rstest]
#[case::interfaces(
    circle(|own, others| (format!("a/I{own}.java"), format!("package a; interface I{own} extends {} {{}}", named("I", others, ", ")))),
    ("a/Cart.java", "package a; class Cart implements I0 { Missing one; Inner two; }"),
    ("a/Base.java", "package a; class Base { class Inner {} }"),
    &["a/Cart Implements a/I0"]
)]
#[case::modules(
    circle(|own, others| (format!("m{own}.ts"), others.iter().map(|other| format!("export * from './m{other}';\n")).collect::<String>() + &format!("export class C{own} {{}}"))),
    ("cart.ts", "import { C7, Missing } from './m0';\nclass Cart { one: C7; two: Missing }"),
    ("other.ts", "export class Missing {}"),
    &["cart/Cart Holds m7/C7"]
)]
#[case::names_for_a_choice(
    circle(|own, others| (format!("t{own}.ts"), format!("{}export type T{own} = {} | O{own};\nexport class O{own} {{}}", others.iter().map(|other| format!("import {{ T{other} }} from './t{other}';\n")).collect::<String>(), named("T", others, " | ")))),
    ("cart.ts", "import { T0 } from './t0';\nclass Cart { one: T0 }"),
    ("other.ts", "export class O0 {}"),
    &["cart/Cart Holds t0/O0", "cart/Cart Holds t1/O1", "cart/Cart Holds t10/O10", "cart/Cart Holds t11/O11", "cart/Cart Holds t2/O2", "cart/Cart Holds t3/O3", "cart/Cart Holds t4/O4", "cart/Cart Holds t5/O5", "cart/Cart Holds t6/O6", "cart/Cart Holds t7/O7", "cart/Cart Holds t8/O8", "cart/Cart Holds t9/O9"]
)]
fn given_files_that_lead_to_each_other_when_linking_then_it_ends_with_what_is_there(
    #[case] files: Vec<(String, String)>,
    #[case] cart: (&str, &str),
    #[case] other: (&str, &str),
    #[case] expected: &[&str],
) {
    // Given
    let files = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).chain([cart, other]);
    let files: Vec<_> = files.collect();

    // When
    let map = map(&files);

    // Then
    let mut of_cart = relations(&map);
    of_cart.retain(|relation| relation.contains("Cart "));
    assert_eq!(of_cart, expected);
}

#[test]
fn given_many_levels_of_interfaces_when_linking_then_each_type_in_them_is_found_once() {
    // Given
    let level = |at: usize| {
        let above = format!(" extends A{0}, B{0}, C{0}", at + 1);
        let all = ["A", "B", "C"].map(|name| format!("interface {name}{at}{above} {{}}\n"));
        all.concat()
    };
    let text: String = (0..40).map(level).collect();
    let top = "interface A40 { class Inner {} }\ninterface B40 {}\ninterface C40 {}\nclass Cart implements A0 { Inner one; }\n";

    // When
    let map = map(&[("a/All.java", &format!("package a;\n{text}{top}"))]);

    // Then
    let mut of_cart = relations(&map);
    of_cart.retain(|relation| relation.contains("Cart "));
    assert_eq!(of_cart, ["a/Cart Holds a/A40/Inner", "a/Cart Implements a/A0"]);
}

const SWIFT: (&str, &str) = ("Package.swift", "let package = Package(name: \"Shop\")");
const ORDER_SWIFT: &str = "public class Order {}";

#[rstest]
#[case::another_target(
    &[SWIFT, ("Sources/Core/Order.swift", ORDER_SWIFT), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::with_the_name_of_the_target(
    &[SWIFT, ("Sources/Core/Order.swift", ORDER_SWIFT), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Core.Order }")],
    &["Cart Holds Order"]
)]
#[case::target_that_is_not_imported(
    &[SWIFT, ("Sources/Core/Order.swift", ORDER_SWIFT), ("Sources/App/Cart.swift", "class Cart { let order: Order }")],
    &[]
)]
#[case::own_target_first(
    &[SWIFT, ("Sources/Core/Order.swift", ORDER_SWIFT), ("Sources/App/Order.swift", "class Order {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &["Cart Holds Order@Sources/App/Order.swift"]
)]
#[case::the_imported_one(
    &[SWIFT, ("Sources/Core/Order.swift", ORDER_SWIFT), ("Sources/Old/Order.swift", ORDER_SWIFT), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &["Cart Holds Order@Sources/Core/Order.swift"]
)]
#[case::two_of_one_name(
    &[("a/Order.swift", ORDER_SWIFT), ("b/Order.swift", ORDER_SWIFT), ("Cart.swift", "class Cart { let order: Order }")],
    &[]
)]
#[case::name_that_the_own_target_has_too(
    &[SWIFT, ("Sources/Core/Order.swift", "public class Order {}"), ("Sources/App/Order.swift", "class Order {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Core.Order\n  let own: App.Order }")],
    &["Cart Holds Order@Sources/App/Order.swift", "Cart Holds Order@Sources/Core/Order.swift"]
)]
#[case::name_of_a_target_with_one_that_it_keeps(
    &[SWIFT, ("Sources/Core/Order.swift", "class Order {}"), ("Sources/App/Bag.swift", "private class Line {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Core.Order\n  let line: App.Line }")],
    &[]
)]
#[case::name_of_a_target_with_one_that_a_file_keeps_beside_it(
    &[SWIFT, ("Sources/Core/Order.swift", "public class Order {}"), ("Sources/Core/Other.swift", "private class Order {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Core.Order }")],
    &["Cart Holds Order@Sources/Core/Order.swift"]
)]
#[case::name_that_only_the_own_target_has(
    &[SWIFT, ("Sources/Core/Line.swift", "public class Line {}"), ("Sources/App/Order.swift", "class Order {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Core.Order }")],
    &[]
)]
#[case::files_of_the_only_target_without_a_folder(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Shop\", sources: [\"Cart.swift\", \"Line.swift\"])])"), ("Sources/Cart.swift", "class Cart { let order: Order\n  let line: Line }"), ("Sources/Line.swift", "class Line {}"), ("Sources/Order.swift", "class Order {}")],
    &["Cart Holds Line"]
)]
#[case::type_and_not_a_value(
    &[("Cart.swift", "class Order {}\nclass Cart { let kind: Order.Type }")],
    &["Cart Uses Order"]
)]
#[case::associated_type(
    &[("Cart.swift", "class Order {}\nprotocol Cart { associatedtype Order\n  func add(_ order: Order) }")],
    &[]
)]
#[case::in_the_class_above(
    &[("Cart.swift", "class Order { class Line {} }\nclass Cart: Order { var line: Line? }\nclass Line {}")],
    &["Cart Extends Order", "Cart Holds Order/Line"]
)]
#[case::parameter_in_an_extension(
    &[("Cart.swift", "class Order {}\nstruct Cart<Order> { struct Line { var order: Order } }\nextension Cart { var top: Order? { nil } }"), ("More.swift", "extension Cart { struct Row { var order: Order } }")],
    &[]
)]
#[case::associated_type_in_an_extension(
    &[("Cart.swift", "class Order {}\nprotocol Cart { associatedtype Order }\nextension Cart { func all(_ order: Order) -> [Order] { [] } }")],
    &[]
)]
#[case::associated_type_of_a_protocol_above(
    &[("Cart.swift", "class Order {}\nprotocol Shelf { associatedtype Order }\nstruct Cart: Shelf { func all(_ order: Order) {} }")],
    &["Cart Implements Shelf"]
)]
#[case::associated_type_of_a_protocol_of_an_extension(
    &[("Cart.swift", "class Order {}\nprotocol Shelf { associatedtype Order }\nstruct Cart {}\nextension Cart: Shelf { func all(_ order: Order) {} }")],
    &["Cart Implements Shelf"]
)]
#[case::associated_type_of_a_protocol_of_another_extension(
    &[("Cart.swift", "class Order {}\nprotocol Shelf { associatedtype Order }\nstruct Cart {}\nextension Cart: Shelf {}"), ("More.swift", "extension Cart { func one(_ order: Order) {} }")],
    &["Cart Implements Shelf"]
)]
#[case::folder_of_a_target_beside_the_package(
    &[("pkg/Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\", path: \"../lib\"), .target(name: \"App\", path: \"App\")])"), ("lib/Order.swift", "class Order {}\npublic class Line {}"), ("pkg/App/Cart.swift", "import Core\nclass Cart { let order: Order\n  let line: Line }")],
    &["Cart Holds Line"]
)]
#[case::sources_of_a_target_in_its_usual_folder(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\", sources: [\"Order.swift\", \"Model\"]), .target(name: \"App\", dependencies: [\"Core\"])])"), ("Sources/Core/Order.swift", "public class Order { let line: Line\n  let note: Note }"), ("Sources/Core/Model/Line.swift", "public class Line {}"), ("Sources/Core/Note.swift", "public class Note {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order\n  let note: Note }")],
    &["Cart Holds Order", "Order Holds Line"]
)]
#[case::file_that_the_sources_do_not_name(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\", path: \"Sources/Core\", sources: [\"Order.swift\"]), .target(name: \"App\")])"), ("Sources/Core/Order.swift", "public class Order { let note: Note }"), ("Sources/Core/Note.swift", "public class Note {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order\n  let note: Note }")],
    &["Cart Holds Order"]
)]
#[case::target_of_some_files_beside_one_with_a_name_from_elsewhere(
    &[("Package.swift", "let core = \"Core\"\nlet package = Package(name: \"Shop\", targets: [.target(name: core), .target(name: \"All\", path: \".\", sources: [\"main.swift\"]), .target(name: \"App\", dependencies: [])])"), ("Sources/Core/Order.swift", "public class Order {}\nclass In {}"), ("Sources/Other/Bad.swift", "class Bad { let own: In }"), ("Sources/App/Bag.swift", "import Core\nclass Bag { let order: Order }")],
    &["Bag Holds Order"]
)]
#[case::what_two_targets_leave_out(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"A\", path: \"A\", exclude: [\"Old\"]), .target(name: \"B\", exclude: [\"Old\"])])"), ("A/Old/Order.swift", "class Order {}"), ("Sources/B/Old/Cart.swift", "class Cart { let order: Order }"), ("A/Old/Bag.swift", "class Bag { let order: Order }")],
    &["Bag Holds Order"]
)]
#[case::file_outside_of_every_target(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\")])"), ("Sources/Core/Order.swift", "class Order {}"), ("Cart.swift", "class Cart { let order: Order }"), ("Other.swift", "class Other { let cart: Cart }")],
    &["Other Holds Cart"]
)]
#[case::file_outside_of_every_target_that_imports_one(
    &[SWIFT, ("Sources/Core/Order.swift", ORDER_SWIFT), ("Demo/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::for_the_package_only(
    &[SWIFT, ("Sources/Core/Order.swift", "package class Order {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order }"), ("other/Package.swift", SWIFT.1), ("other/Sources/Web/Bag.swift", "import Core\nclass Bag { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::target_of_the_own_package_first(
    &[("a/Package.swift", SWIFT.1), ("a/Sources/Core/Order.swift", ORDER_SWIFT), ("b/Package.swift", SWIFT.1), ("b/Sources/Core/Order.swift", ORDER_SWIFT), ("b/Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &["Cart Holds Order@b/Sources/Core/Order.swift"]
)]
#[case::target_written_with_number_signs(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: #\"Core\"#, path: #\"Lib\"#), .target(name: \"App\", path: \"App\")])"), ("Lib/Order.swift", ORDER_SWIFT), ("App/Cart.swift", "import Core\nclass Cart { let order: Order }"), ("App/Bag.swift", "class Bag { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::target_written_on_several_lines(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"\"\"\n  Core\n  \"\"\", path: \"\"\"\n  Lib\n  \"\"\"), .target(name: \"App\", path: \"App\")])"), ("Lib/Order.swift", ORDER_SWIFT), ("App/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::package_in_a_target_of_all_files(
    &[("Package.swift", "let package = Package(name: \"All\", targets: [.target(name: \"Root\", path: \".\")])"), ("Bag.swift", "class Bag { let data: Data }"), ("Modules/Package.swift", "let package = Package(name: \"Modules\", targets: [.target(name: \"Core\")])"), ("Modules/Sources/Data.swift", "class Data {}\nclass Cart { let data: Data }")],
    &["Cart Holds Data"]
)]
#[case::targets_in_one_folder(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"A\", path: \"Sources\", sources: [\"A\"]), .target(name: \"B\", path: \"Sources\", sources: [\"B/\", \"C\"])])"), ("Sources/A/Data.swift", "class Data {}\nclass Cart { let data: Data }"), ("Sources/B/Bag.swift", "class Bag { let data: Data\n let line: Line }"), ("Sources/C/Line.swift", "class Line {}")],
    &["Bag Holds Line", "Cart Holds Data"]
)]
#[case::files_of_a_target(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"A\", path: \"Src\", sources: [\"Model\", \"./Data.swift\"]), .target(name: \"B\", path: \"Src\", sources: [\"Bag.swift\"])])"), ("Src/Data.swift", "class Data { let line: Line }"), ("Src/Model/Line.swift", "class Line { let data: Data }"), ("Src/Bag.swift", "class Bag { let data: Data }")],
    &["Data Holds Line", "Line Holds Data"]
)]
#[case::sources_that_the_manifest_makes_up(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"A\", path: \"Sources\", sources: shared), .target(name: \"B\"), .target(name: \"C\", dependencies: [\"B\"])])"), ("Sources/A/Data.swift", "class Data {}\nclass Cart { let data: Data }"), ("Sources/B/Bag.swift", "class Bag { let data: Data }")],
    &["Cart Holds Data"]
)]
#[case::sources_with_something_added(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"A\", path: \"Src\", sources: [\"A\"] + more), .target(name: \"B\", path: \"Lib\")])"), ("Src/A/Data.swift", "class Data {}"), ("Src/M/Bag.swift", "class Bag { let data: Data }")],
    &["Bag Holds Data"]
)]
#[case::remark_in_a_remark(
    &[("Package.swift", "/* a /* b */ .target(name: \"Ghost\", path: \"App\") */\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Core\", path: \"Lib\"), .target(name: \"App\", path: \"App\")])"), ("Lib/Order.swift", ORDER_SWIFT), ("App/Cart.swift", "import Core\nclass Cart { let order: Order }"), ("Lib/Line.swift", "import Ghost\npublic class Line { let cart: Cart }")],
    &["Cart Holds Order"]
)]
#[case::target_with_a_name_from_elsewhere(
    &[("Package.swift", "let core = \"Core\"\nlet package = Package(name: \"Shop\", targets: [.target(name: core), .target(name: \"App\", dependencies: [])])"), ("Sources/Core/Order.swift", "public class Order {}\nclass Line {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order\n  let line: Line }")],
    &["Cart Holds Order"]
)]
#[case::what_is_inside_of_a_public_type(
    &[SWIFT, ("Sources/Core/Order.swift", "public enum Status { struct Kind {}\n  public struct Open {} }\npublic class Order { class Line {} }"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let kind: Status.Kind\n  let open: Status.Open\n  let line: Order.Line }")],
    &["Cart Holds Status/Open"]
)]
#[case::folder_that_a_target_leaves_out(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"A\", path: \"Src\", exclude: [\"B\"], sources: [\"A\", \"B\"]), .target(name: \"C\", exclude: [\"Old\", \"Note.swift\"])])"), ("Src/A/Data.swift", "class Data {}\nclass Cart { let data: Data }"), ("Src/B/Bag.swift", "class Bag { let data: Data }"), ("Sources/C/Line.swift", "class Line {}\nclass Row { let line: Line }"), ("Sources/C/Old/Box.swift", "class Box { let line: Line }"), ("Sources/C/Note.swift", "class Note { let line: Line }")],
    &["Cart Holds Data", "Row Holds Line"]
)]
#[case::what_another_target_keeps(
    &[SWIFT, ("Sources/Core/Order.swift", "class Order {}"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &[]
)]
#[case::what_a_test_may_see(
    &[SWIFT, ("Sources/Core/Order.swift", "class Order {}\nprivate class Line {}"), ("Tests/CoreTests/Cart.swift", "@testable import Core\nclass Cart { let order: Order\n  let line: Line }")],
    &["Cart Holds Order"]
)]
#[case::what_another_file_keeps(
    &[("Order.swift", "private struct Order {}\nfileprivate typealias Line = Bag\nstruct Bag { let order: Order }"), ("Cart.swift", "class Cart { let order: Order\n  let line: Line }")],
    &["Bag Holds Order"]
)]
#[case::type_in_a_public_extension(
    &[SWIFT, ("Sources/Core/Order.swift", "public enum Shop {}\npublic extension Shop { struct Order {} }\nextension Shop { struct Line {} }"), ("Sources/App/Cart.swift", "import Core\nclass Cart { let order: Shop.Order\n  let line: Shop.Line }")],
    &["Cart Holds Shop/Order"]
)]
#[case::one_target_without_a_folder(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [\n  // .target(name: \"Old\")\n  .target(name: \"Shop\"), .testTarget(name: \"ShopTests\", dependencies: [.target(name: \"Shop\")])])"), ("Sources/Models/Order.swift", "class Order {}"), ("Sources/Views/Cart.swift", "class Cart { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::folders_that_the_manifest_names(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\", path: \"Core\"), .target(name: \"App\", dependencies: [\"Core\"], path: \"./App/\")])"), ("Core/Order.swift", ORDER_SWIFT), ("App/Cart.swift", "class Cart { let order: Order }"), ("App/Bag.swift", "import Core\nclass Bag { let order: Order }")],
    &["Bag Holds Order"]
)]
#[case::target_with_a_path_that_is_nil(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\", path: nil), .target(name: \"App\")])"), ("src/Core/Order.swift", ORDER_SWIFT), ("src/App/Cart.swift", "import Core\nclass Cart { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::target_whose_name_is_put_together(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\" + \"Kit\"), .target(name: \"App\")])"), ("Sources/CoreKit/Order.swift", ORDER_SWIFT), ("Sources/App/Cart.swift", "import CoreKit\nclass Cart { let order: Order }")],
    &["Cart Holds Order"]
)]
#[case::files_outside_of_all_targets(
    &[("Package.swift", "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\"), .target(name: \"App\")])"), ("Sources/Scratch/Item.swift", "class Item {}"), ("Tools/Cart.swift", "class Cart { let item: Item }")],
    &["Cart Holds Item"]
)]
fn given_swift_when_a_type_is_named_then_the_right_one_is_meant(#[case] files: Files<'_>, #[case] expected: &[&str]) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

const ORDER_PHP: &str = "<?php\nnamespace Shop;\nclass Order {}";

#[rstest]
#[case::imported(
    &[("a.php", ORDER_PHP), ("b.php", "<?php\nnamespace App;\nuse Shop\\Order;\nclass Cart { public Order $order; }")],
    &["App/Cart Holds Shop/Order"]
)]
#[case::space_imported(
    &[("a.php", ORDER_PHP), ("b.php", "<?php\nnamespace App;\nuse Shop;\nclass Cart { public Shop\\Order $order; }")],
    &["App/Cart Holds Shop/Order"]
)]
#[case::from_the_outermost(
    &[("a.php", ORDER_PHP), ("b.php", "<?php\nnamespace App;\nclass Cart { public \\Shop\\Order $order; }")],
    &["App/Cart Holds Shop/Order"]
)]
#[case::from_here(
    &[("a.php", ORDER_PHP), ("b.php", "<?php\nnamespace App;\nclass Cart { public Shop\\Order $order; }")],
    &[]
)]
#[case::outer_space_is_not_looked_at(
    &[("a.php", ORDER_PHP), ("b.php", "<?php\nnamespace Shop\\Web;\nclass Cart { public Order $order; }")],
    &[]
)]
#[case::without_a_space(
    &[("a.php", "<?php\nclass Order {}"), ("b.php", "<?php\nnamespace Shop;\nclass Cart { public Order $order; }"), ("c.php", "<?php\nclass Bag { public Order $order; }")],
    &["Bag Holds Order"]
)]
#[case::function_of_that_name(
    &[("a.php", ORDER_PHP), ("b.php", "<?php\nnamespace App;\nuse function Shop\\Order;\nuse Shop\\{function Order as sum};\nclass Cart { public Order $order; }")],
    &[]
)]
#[case::own_program_first(
    &[("a/composer.json", "{}"), ("b/composer.json", "{}"), ("a/order.php", ORDER_PHP), ("b/order.php", ORDER_PHP), ("b/cart.php", "<?php\nnamespace Shop;\nclass Cart extends Order {}")],
    &["Shop/Cart Extends Shop/Order@b/order.php"]
)]
fn given_php_when_a_class_is_named_then_the_right_one_is_meant(#[case] files: Files<'_>, #[case] expected: &[&str]) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

const GEMS: &[(&str, &str)] = &[("a/Gemfile", ""), ("b/b.gemspec", "")];
const LINES_RB: &str = "class Line; end\nmodule Shop\n  class Line; end\nend\n";

#[rstest]
#[case::around_it(&[("a.rb", LINES_RB), ("b.rb", "module Shop\n  class Cart < Line; end\nend")], &["Shop/Cart Extends Shop/Line"])]
#[case::two_modules_that_mean_two_things(
    &[("a.rb", "module A\n  class Shop; end\nend\nclass Shop; end"), ("b.rb", "module A\n  module B\n    class Shop::Cart < Shop; end\n  end\nend\nmodule C::D\n  class Shop::Bag < Shop; end\nend")],
    &["A/Shop/Cart Extends A/Shop", "Shop/Bag Extends Shop"]
)]
#[case::from_elsewhere(
    &[("a.rb", "module Shop\n  class Line; end\n  class Active::Base\n    ONE = Line.new\n  end\n  class Order < Active::Base; end\nend")],
    &["Active/Base Holds Shop/Line", "Shop/Order Extends Active/Base"]
)]
#[case::inside_of_a_class_with_such_a_name(
    &[("a.rb", "module Shop\n  module Admin; end\n  class Admin::Report\n    class Row; end\n    class Row::Cell; end\n    class Table < Row::Cell; end\n  end\nend"), ("b.rb", "class Row; end\nclass Other < Row::Cell; end")],
    &["Shop/Admin/Report/Table Extends Shop/Admin/Report/Row/Cell"]
)]
#[case::inside_of_one_from_another_file(
    &[("a.rb", "module Shop\n  module Admin; end\n  class Admin::Report\n    class Row::Cell; end\n    class Table < Row::Cell; end\n  end\nend"), ("b.rb", "module Shop\n  class Admin::Report\n    class Row; end\n  end\nend\nclass Row; end")],
    &["Shop/Admin/Report/Table Extends Shop/Admin/Report/Row/Cell"]
)]
#[case::modules_of_another_gem(
    &[("a/Gemfile", ""), ("b/b.gemspec", ""), ("a/lib/a.rb", "module Features; end\nmodule Outer\n  class Features::Widget; end\nend\nclass Own < Features::Widget; end"), ("b/lib/b.rb", "module Outer\n  module Features; end\nend")],
    &["Own Extends Features/Widget"]
)]
#[case::modules_that_only_another_gem_has(
    &[("a/Gemfile", ""), ("b/b.gemspec", ""), ("a/lib/a.rb", "module Outer\n  class Features::Widget; end\n  class Own < Features::Widget; end\nend"), ("b/lib/b.rb", "module Outer\n  module Features; end\nend")],
    &["Outer/Own Extends Outer/Features/Widget"]
)]
#[case::written_in_one_name(&[("a.rb", LINES_RB), ("b.rb", "class Shop::Cart < Line; end")], &["Shop/Cart Extends Line"])]
#[case::inside_of_one_name(&[("a.rb", LINES_RB), ("b.rb", "class Shop::Cart\n  ONE = Line.new\nend")], &["Shop/Cart Holds Line"])]
#[case::from_the_outermost(&[("a.rb", LINES_RB), ("b.rb", "module Shop\n  class Cart < ::Line; end\nend")], &["Shop/Cart Extends Line"])]
#[case::around_before_above(
    &[("a.rb", "class Base\n  class Line; end\nend\nmodule Shop\n  class Line; end\n  class Cart < Base\n    ONE = Line.new\n  end\nend")],
    &["Shop/Cart Extends Base", "Shop/Cart Holds Shop/Line"]
)]
#[case::above_before_outside(
    &[("a.rb", "class Line; end\nclass Base\n  class Line; end\nend\nclass Cart < Base\n  ONE = Line.new\nend")],
    &["Cart Extends Base", "Cart Holds Base/Line"]
)]
#[case::ruby_mixed_into_the_class_itself(
    &[("a.rb", "class Item; end\nmodule M\n  class Item; end\n  def go; end\nend\nclass Cart\n  extend M\n  def initialize; @item = Item.new; end\nend")],
    &["Cart Holds Item", "Cart Implements M"]
)]
#[case::module_in_the_class(
    &[("a.rb", "module Loud; end\nclass Cart\n  module Loud; end\n  include Loud\nend")],
    &["Cart Implements Cart/Loud"]
)]
#[case::elsewhere(&[("a.rb", "module Shop\n  class Line; end\nend\nclass Cart < Line; end")], &[])]
#[case::folders_without_a_program(
    &[("a/line.rb", "class Line; end"), ("b/line.rb", "class Line; end"), ("b/cart.rb", "class Cart < Line; end")],
    &[]
)]
#[case::class_in_two_files_without_a_program(
    &[("lib/line.rb", "class Line; end"), ("lib/line/size.rb", "class Line\n  class Size; end\nend"), ("lib/cart.rb", "class Cart < Line; end")],
    &["Cart Extends Line"]
)]
#[case::own_program_first(
    &[GEMS[0], GEMS[1], ("a/line.rb", "class Line; end"), ("b/line.rb", "class Line; end"), ("b/cart.rb", "class Cart < Line; end")],
    &["Cart Extends Line@b/line.rb"]
)]
#[case::class_of_another_module(
    &[("a.rb", LINES_RB), ("b.rb", "module Outer\n  class Card; end\n  class Shop::Line\n    ONE = Card.new\n  end\n  class Cart < Shop::Line; end\nend")],
    &["Outer/Cart Extends Shop/Line", "Shop/Line Holds Outer/Card"]
)]
#[case::class_of_the_nearest_module(
    &[("a.rb", LINES_RB), ("b.rb", "module Outer\n  module Shop; end\n  class Shop::Line; end\n  class Cart < Shop::Line; end\nend")],
    &["Outer/Cart Extends Outer/Shop/Line"]
)]
#[case::module_that_two_gems_open(
    &[GEMS[0], GEMS[1], ("a/shop.rb", "module Shop\n  def self.a; end\n  class Line; end\nend"), ("b/shop.rb", "module Shop\n  def self.b; end\nend"), ("c/cart.rb", "class Cart < Shop::Line; end")],
    &["Cart Extends Shop/Line"]
)]
#[case::module_without_methods_in_one_with_methods(
    &[("a.rb", "module Shop\n  def self.a; end\nend"), ("b.rb", "module Shop\n  module Pay\n    class Line; end\n  end\nend"), ("c.rb", "class Cart < Shop::Pay::Line; end")],
    &["Cart Extends Shop/Pay/Line"]
)]
#[case::field_called_like_a_method(
    &[("a.rb", "class Line; end\nclass Cart\n  def self.line; end\n  def line; @line; end\n  def initialize\n    @line, @size = Line.new, 2\n  end\nend")],
    &["Cart Holds Line"]
)]
#[case::values_that_cannot_be_told_apart(
    &[("a.rb", "class Line; end\nclass Cart\n  def initialize\n    @line, *@rest = Line.new, 2\n  end\nend")],
    &[]
)]
#[case::in_the_first_of_several_included_at_once(
    &[("a.rb", "module First\n  def a; end\n  class Line; end\nend\nmodule Last\n  def b; end\n  class Line; end\nend\nclass Order\n  include First, Last\n  def initialize\n    @line = Line.new\n  end\nend")],
    &["Order Holds First/Line", "Order Implements First", "Order Implements Last"]
)]
#[case::in_an_included_module_before_the_class_above(
    &[("a.rb", "class Parent\n  class Line; end\nend\nmodule First\n  def a; end\n  class Line; end\nend\nmodule Last\n  def b; end\n  class Line; end\nend\nclass Order < Parent\n  include First\n  include Last\n  def initialize\n    @line = Line.new\n  end\nend")],
    &["Order Extends Parent", "Order Holds Last/Line", "Order Implements First", "Order Implements Last"]
)]
fn given_ruby_when_a_class_is_named_then_the_right_one_is_meant(#[case] files: Files<'_>, #[case] expected: &[&str]) {
    // Given
    let files = files.to_vec();

    // When
    let map = map(&files);

    // Then
    assert_eq!(relations(&map), expected);
}

const BOTH_FORMS: (&str, &str) = (
    "shop/package.json",
    "{\"name\": \"shop\", \"exports\": {\".\": {\"import\": \"./new.mjs\", \"require\": \"./old.cjs\"}, \"./pay\": {\"import\": \"./new.mjs\", \"require\": \"./old.cjs\"}}}",
);

#[rstest]
#[case::import("import { Base } from 'shop';", "shop/new/Base")]
#[case::require("const { Base } = require('shop');", "shop/old/Base")]
#[case::import_of_a_part("import { Base } from 'shop/pay';", "shop/new/Base")]
#[case::require_of_a_part("const { Base } = require('shop/pay');", "shop/old/Base")]
fn given_package_with_other_files_for_require_when_a_class_is_taken_from_it_then_the_way_of_taking_it_counts(
    #[case] taken: &str,
    #[case] expected: &str,
) {
    // Given
    let cart = format!("{taken}\nclass Cart extends Base {{}}");
    let new = ("shop/new.mjs", "export class Base {}");
    let old = ("shop/old.cjs", "exports.Base = class Base {};");

    // When
    let map = map(&[BOTH_FORMS, new, old, ("cart.js", &cart)]);

    // Then
    assert_eq!(relations(&map), [format!("cart/Cart Extends {expected}")]);
}

#[rstest]
#[case::with_braces(["namespace Shop {", "}\nnamespace Shop {", "}"])]
#[case::without_braces(["namespace Shop;", "namespace Shop;", ""])]
fn given_namespace_of_php_that_is_declared_twice_when_both_import_the_same_name_then_each_has_its_own(
    #[case] around: [&str; 3],
) {
    // Given
    let [first, second, end] = around;
    let text = format!(
        "<?php\n{first}\nuse A\\Item;\nclass Cart {{ private Item $item; }}\n{second}\nuse B\\Item;\nclass Bag {{ private Item $item; }}\n{end}\n"
    );
    let items = [("a.php", "<?php\nnamespace A;\nclass Item {}"), ("b.php", "<?php\nnamespace B;\nclass Item {}")];

    // When
    let map = map(&[items[0], items[1], ("shop.php", &text)]);

    // Then
    assert_eq!(relations(&map), ["Shop/Bag Holds B/Item", "Shop/Cart Holds A/Item"]);
}

#[rstest]
#[case::another_type("import struct Core.Marker\nimport Other", "Item@Sources/Other/a.swift")]
#[case::this_type("import struct Core.Item", "Item@Sources/Core/a.swift")]
fn given_import_of_one_type_of_swift_when_a_type_is_named_then_only_that_one_comes_from_there(
    #[case] imports: &str,
    #[case] expected: &str,
) {
    // Given
    let cart = format!("{imports}\nclass Cart {{ var item: Item }}");
    let core = ("Sources/Core/a.swift", "public struct Marker {}\npublic struct Item {}");
    let other = ("Sources/Other/a.swift", "public struct Item {}");

    // When
    let map = map(&[("Package.swift", ""), core, other, ("Sources/Shop/a.swift", &cart)]);

    // Then
    assert_eq!(relations(&map), [format!("Cart Holds {expected}")]);
}

#[rstest]
#[case::types_come(
    [false, true],
    &[("order.d.ts", Change::Added)],
    &[("order/Order", Change::Added), ("order/Order@order.js", Change::Removed)]
)]
#[case::types_go(
    [true, false],
    &[("order.d.ts", Change::Removed)],
    &[("order/Order", Change::Added), ("order/Order@order.d.ts", Change::Removed)]
)]
fn given_class_of_javascript_when_a_file_with_its_types_comes_or_goes_then_the_class_itself_is_the_same(
    #[case] has_types: [bool; 2],
    #[case] expected: &[(&str, Change)],
    #[case] meant: &[(&str, Change)],
) {
    // Given
    let code = ("order.js", "export class Order { pay() {} }");
    let types = ("order.d.ts", "export declare class Order { pay(): void; cancel(): void }");
    let user = ("cart.ts", "import { Order } from './order';\nclass Cart { order: Order }");
    let [before, after] = has_types.map(|has| map(&[code, user, types][..2 + usize::from(has)]));

    // When
    let changes = compare(&before, &after);

    // Then
    let classes = changes.classes.iter().filter(|class| class.class.name == "Order" && class.change != Change::Same);
    let told: Vec<_> = classes.map(|class| (class.class.places[0].path.to_str().unwrap(), class.change)).collect();
    assert_eq!(told, expected);
    let relations: Vec<_> = changes.relations.iter().map(|it| (it.relation.to.as_str(), it.change)).collect();
    assert_eq!(relations, meant);
}

#[test]
fn given_class_in_several_files_when_they_are_read_in_another_order_then_it_is_the_same() {
    // Given
    let first = ("a.rb", "class Order\n  include Paid\nend");
    let second = ("b.rb", "class Order\n  include Audited\nend");

    // When
    let maps = [map(&[first, second]), map(&[second, first])];

    // Then
    assert_eq!(maps[0], maps[1]);
}

#[test]
fn given_class_of_this_name_in_another_language_when_one_is_deleted_then_only_that_one_is_gone() {
    // Given
    let swift = ("swift/Order.swift", "class Order {}");
    let before = map(&[("ruby/order.rb", "class Order; end"), swift]);
    let after = map(&[swift]);

    // When
    let changes = compare(&before, &after);

    // Then
    let classes = changes.classes.iter().filter(|class| class.class.kind != ClassKind::File);
    let told: Vec<_> = classes.map(|class| (class.class.places[0].path.to_str(), class.change)).collect();
    assert_eq!(told, [(Some("ruby/order.rb"), Change::Removed)]);
}

const BARREL: &str = "export * from './a';\nexport * from './b';";

#[rstest]
#[case::private(&[("a.js", "class Base {}\nexport const RATE = 1;"), ("b.js", "export class Base {}")], &["cart/Cart Extends b/Base"])]
#[case::given_in_a_list(&[("a.js", "class Base {}\nexport { RATE };"), ("b.js", "class Base {}\nexport { Base };")], &["cart/Cart Extends b/Base"])]
#[case::given_as_default(&[("a.js", "export default class Base {}"), ("b.js", "export class Base {}")], &["cart/Cart Extends b/Base"])]
#[case::typed(&[("a.ts", "class Base {}\nexport type Rate = number;"), ("b.ts", "export declare class Base {}")], &["cart/Cart Extends b/Base"])]
#[case::given_by_both(&[("a.js", "export class Base {}"), ("b.js", "export class Base {}")], &[])]
fn given_module_that_passes_on_everything_of_two_when_both_have_the_class_then_only_an_exported_one_is_meant(
    #[case] files: Files<'_>,
    #[case] expected: &[&str],
) {
    // Given
    let cart = ("cart.js", "import { Base } from './all';\nclass Cart extends Base {}");

    // When
    let map = map(&[files, &[("all.js", BARREL), cart]].concat());

    // Then
    assert_eq!(relations(&map), expected);
}

#[rstest]
#[case::its_own_is_kept("class Base {}\nexport * from './a';", &["cart/Cart Extends a/Base"])]
#[case::its_own_is_given("export class Base {}\nexport * from './a';", &["cart/Cart Extends all/Base"])]
#[case::one_of_a_package("import { Outside } from 'orm';\nclass Base {}\nexport { Outside as Base };", &[])]
fn given_module_with_a_class_of_the_same_name_when_it_gives_another_one_then_that_is_meant(
    #[case] all: &str,
    #[case] expected: &[&str],
    #[values("js", "ts")] end: &str,
) {
    // Given
    let [all_path, a_path, cart_path] = ["all", "a", "cart"].map(|name| format!("{name}.{end}"));
    let cart = "import { Base } from './all';\nclass Cart extends Base {}";

    // When
    let map = map(&[(&all_path, all), (&a_path, "export class Base {}"), (&cart_path, cart)]);

    // Then
    assert_eq!(relations(&map), expected);
}

#[test]
fn given_name_that_is_exported_twice_when_it_is_required_then_the_last_one_counts() {
    // Given
    let all = "exports.Base = require('./a').Base;\nexports.Base = require('./b').Base;";
    let classes = [("a.js", "exports.Base = class Base {};"), ("b.js", "exports.Base = class Base {};")];
    let cart = "const { Base } = require('./all');\nclass Cart extends Base {}";

    // When
    let map = map(&[classes[0], classes[1], ("all.js", all), ("cart.js", cart)]);

    // Then
    assert_eq!(relations(&map), ["cart/Cart Extends b/Base"]);
}

#[test]
fn given_other_name_for_a_type_in_two_targets_of_swift_when_only_one_is_imported_then_that_one_is_meant() {
    // Given
    let core = ("Sources/Core/a.swift", "public class Real {}\npublic typealias Item = Real");
    let fixtures = ("Sources/Fixtures/a.swift", "public class Fake {}\npublic typealias Item = Fake");
    let app = ("Sources/App/a.swift", "import Core\nclass Cart { var item: Item }");
    let manifest = (
        "Package.swift",
        "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\"), .target(name: \"Fixtures\"), .target(name: \"App\")])",
    );

    // When
    let map = map(&[manifest, core, fixtures, app]);

    // Then
    assert_eq!(relations(&map), ["Cart Holds Real"]);
}

const PASSES_ON_TWO: (&str, &str) = ("index.js", "export * from './widgets.js';\nexport * from './legacy';");
const GIVES_A_DEFAULT: (&str, &str) = ("widgets.js", "export { default as Base } from './base.js';");

#[rstest]
#[case::other_one_is_kept(
    ("legacy.js", "class Base {}\nexport class Old extends Base {}"),
    &["cart/Cart Extends base/Base", "legacy/Old Extends legacy/Base"]
)]
#[case::nobody_knows_about_the_other_one(
    ("legacy.cjs", "class Base {}\nexports.Old = class Old extends Base {};"),
    &["legacy/Old Extends legacy/Base"]
)]
#[case::other_one_is_exported_too(("legacy.js", "export class Base {}"), &[])]
fn given_default_class_that_is_passed_on_with_a_name_when_another_module_has_one_of_that_name_then_it_is_not_taken_for_kept(
    #[case] legacy: (&str, &str),
    #[case] expected: &[&str],
) {
    // Given
    let base = ("base.js", "export default class Base {}");
    let cart = ("cart.js", "import { Base } from './index.js';\nclass Cart extends Base {}");

    // When
    let map = map(&[base, GIVES_A_DEFAULT, PASSES_ON_TWO, legacy, cart]);

    // Then
    assert_eq!(relations(&map), expected);
}

const TARGETS: (&str, &str) = (
    "Package.swift",
    "let package = Package(name: \"Shop\", targets: [.target(name: \"Core\"), .target(name: \"Pay\"), .target(name: \"App\")])",
);

#[rstest]
#[case::type_in_a_type_of_the_same_name(
    "public class Shop { public class Item {} }",
    "import Core\nclass Shop { class Item {} }\nclass Cart { var item: Core.Shop.Item }",
    &["Cart Holds Shop/Item@Sources/Core/a.swift"]
)]
#[case::type_that_an_extension_adds(
    "public class Order {}\nextension Core.Order { public struct Audit {} }",
    "import Core\nclass Cart { var audit: Core.Order.Audit }",
    &["Cart Holds Order/Audit"]
)]
#[case::other_name_that_an_extension_of_elsewhere_adds(
    "public class Order {}\npublic class Real {}",
    "import Core\nextension Core.Order { typealias Audit = Real }\nclass Cart { var audit: Order.Audit }",
    &["Cart Holds Real"]
)]
#[case::other_name_in_a_type_of_the_same_name(
    "public class Real {}\npublic class Shop { public typealias Item = Real }",
    "import Core\nclass Shop { class Item {} }\nclass Cart { var item: Core.Shop.Item }",
    &["Cart Holds Real"]
)]
#[case::added_to_both_types_of_the_same_name(
    "public class Order {}",
    "import Core\nclass Order { struct Audit { var own: Int } }\nextension Core.Order { struct Audit { var far: Int } }\nclass Cart { var a: Core.Order.Audit; var b: Order.Audit }",
    &["Cart Holds Core/Order/Audit", "Cart Holds Order/Audit"]
)]
#[case::the_type_itself_beside_what_is_added(
    "public class Order { public class Line {} }",
    "import Core\nclass Order {}\nextension Core.Order { struct Audit {} }\nclass Cart { var o: Core.Order; var l: Core.Order.Line }\nclass Sub: Core.Order {}",
    &["Cart Holds Order/Line", "Cart Holds Order@Sources/Core/a.swift", "Sub Extends Order@Sources/Core/a.swift"]
)]
#[case::protocol_that_is_added(
    "public class Order {}",
    "import Core\nprotocol Pays {}\nclass Order {}\nextension Core.Order: Pays { enum Kind { case one } }",
    &["Order@Sources/Core/a.swift Implements Pays"]
)]
#[case::other_names_added_to_two_targets(
    "public class Coin {}",
    "import Core\nimport Pay\nclass Far {}\nclass Near {}\nextension Core.Coin { typealias Audit = Far }\nextension Pay.Coin { typealias Audit = Near }\nclass Cart { var b: Pay.Coin.Audit }",
    &["Cart Holds Near"]
)]
#[case::other_name_of_the_own_target(
    "public class Item {}",
    "import Core\nclass Local {}\ntypealias Item = Local\nclass Cart { var item: Item }",
    &["Cart Holds Local"]
)]
#[case::added_to_types_of_two_targets(
    "public class Coin {}",
    "import Core\nimport Pay\nextension Core.Coin { struct Audit { var core: Int } }\nextension Pay.Coin { struct Audit { var pay: Int } }\nclass Cart { var a: Core.Coin.Audit; var b: Pay.Coin.Audit }",
    &["Cart Holds Core/Coin/Audit", "Cart Holds Pay/Coin/Audit"]
)]
#[case::added_beside_a_type_of_the_same_name(
    "public class Order {}",
    "import Core\nclass Order {}\nextension Core.Order { struct Audit {} }\nclass Cart { var a: Core.Order.Audit }",
    &["Cart Holds Core/Order/Audit"]
)]
#[case::inherited_in_a_type_of_the_same_name(
    "public class Parent { public class Item {} }\npublic class Shop: Parent {}",
    "import Core\nclass Shop { class Item {} }\nclass Cart { var item: Core.Shop.Item }",
    &["Cart Holds Parent/Item", "Shop@Sources/Core/a.swift Extends Parent"]
)]
#[case::other_name_beside_a_class_that_is_not_imported(
    "public class Real {}\npublic typealias Coin = Real",
    "import Core\nclass Cart { var coin: Coin }",
    &["Cart Holds Real"]
)]
#[case::only_the_type_that_is_imported(
    "public struct Marker {}\npublic struct Item {}",
    "import struct Core.Marker\nclass Cart { var marker: Core.Marker; var item: Core.Item }",
    &["Cart Holds Marker"]
)]
fn given_targets_of_swift_when_one_names_a_type_of_another_then_only_what_it_sees_there_is_meant(
    #[case] core: &str,
    #[case] app: &str,
    #[case] expected: &[&str],
) {
    // Given
    let pay = ("Sources/Pay/a.swift", "public class Coin {}");

    // When
    let map = map(&[TARGETS, pay, ("Sources/Core/a.swift", core), ("Sources/App/a.swift", app)]);

    // Then
    assert_eq!(relations(&map), expected);
}

#[test]
fn given_prototype_that_another_file_sets_when_it_is_another_one_from_outside_then_the_class_has_changed() {
    // Given
    let order = ("order.js", "export class Order {}");
    let text = |above: &str| {
        format!(
            "import {{ Order }} from './order';\nimport {{ Old, New }} from 'elsewhere';\nObject.setPrototypeOf(Order.prototype, {above}.prototype);"
        )
    };
    let [before, after] = [text("Old"), text("New")].map(|text| map(&[order, ("setup.js", &text)]));

    // When
    let changes = compare(&before, &after);

    // Then
    let changed: Vec<_> = changes.classes.iter().map(|class| (class.class.id.as_str(), class.change)).collect();
    assert_eq!(changed, [("order/Order", Change::Changed)]);
}

#[rstest]
#[case::in_a_block("if (flag) { const Line = other; } this.line = new Line();", &["cart/Cart Holds cart/Line"])]
#[case::of_a_loop("for (const Line of other) { this.line = new Line(); }", &[])]
#[case::of_a_loop_and_everywhere("for (var Line of other) {} this.line = new Line();", &[])]
#[case::everywhere("if (flag) { var Line = other; } this.line = new Line();", &[])]
#[case::caught("try { flag(); } catch (Line) { this.line = new Line(); }", &[])]
#[case::caught_before("try { flag(); } catch ({ Line }) {} this.line = new Line();", &["cart/Cart Holds cart/Line"])]
#[case::in_the_same_block("if (flag) { const Line = other; this.line = new Line(); }", &[])]
fn given_name_in_a_constructor_when_a_field_is_made_then_it_counts_only_where_it_reaches(
    #[case] body: &str,
    #[case] expected: &[&str],
) {
    // Given
    let text = format!("class Line {{}}\nclass Cart {{ constructor(flag, other) {{ {body} }} }}");

    // When
    let map = map(&[("cart.js", &text)]);

    // Then
    assert_eq!(relations(&map), expected);
}

/// At the end of the runtime of Orca, with a type of the same name.
#[test]
fn given_class_that_is_exported_through_a_value_that_nobody_can_follow_when_it_is_imported_then_it_is_meant() {
    // Given
    let order = "class Order {}\ntype OrderExport = Surface<Order>\nconst OrderExport: { new (): OrderExport } = mix(Order)\nexport { OrderExport as Order }";
    let cart = "import { Order } from './order';\nclass Cart { order: Order }";

    // When
    let map = map(&[("order.ts", order), ("cart.ts", cart)]);

    // Then
    assert_eq!(relations(&map), ["cart/Cart Holds order/Order"]);
}

#[rstest]
#[case::another_class("module.exports = { Base: Actual };", &["cart/Cart Extends base/Actual"])]
#[case::given_alone("exports.Base = Actual;", &["cart/Cart Extends base/Actual"])]
#[case::its_own("module.exports = { Base, Actual };", &["cart/Cart Extends base/Base"])]
#[case::not_known("const Other = mix(Actual); module.exports = { Base: Other };", &[])]
fn given_class_with_the_name_of_an_export_when_it_is_required_then_what_is_exported_is_meant(
    #[case] exports: &str,
    #[case] expected: &[&str],
) {
    // Given
    let base = format!("class Base {{}}\nclass Actual {{}}\n{exports}");
    let cart = "const { Base } = require('./base');\nclass Cart extends Base {}";

    // When
    let map = map(&[("base.cjs", &base), ("cart.js", cart)]);

    // Then
    assert_eq!(relations(&map), expected);
}

#[rstest]
#[case::javascript("shop/src/index.js", "shop/lib/Order")]
#[case::typescript("shop/src/index.ts", "shop/src/Order")]
fn given_package_with_types_when_typescript_imports_it_then_its_sources_count_only_when_they_have_types(
    #[case] source: &str,
    #[case] expected: &str,
) {
    // Given
    let manifest = ("shop/package.json", "{\"name\": \"shop\", \"exports\": \"./lib/index.js\"}");
    let types = ("shop/lib/index.d.ts", "export declare class Order {}");
    let cart = ("app/cart.ts", "import { Order } from 'shop';\nclass Cart { order: Order }");

    // When
    let map = map(&[manifest, types, (source, "export class Order {}"), cart]);

    // Then
    let relations = relations(&map);
    assert_eq!(relations.len(), 1, "{relations:?}");
    assert!(relations[0].ends_with(expected), "{relations:?}");
}

#[test]
fn given_static_field_when_the_constructor_makes_one_of_the_same_name_then_they_are_two() {
    // Given
    let text = "class Catalog {}\nclass Line {}\nclass Cart { static item = new Catalog(); constructor() { this.item = new Line(); } }";

    // When
    let map = map(&[("cart.js", text)]);

    // Then
    let cart = map.classes.iter().find(|class| class.name == "Cart").unwrap();
    let fields = cart.members.iter().filter(|member| member.name == "item").map(|member| member.is_static);
    assert_eq!(fields.collect::<Vec<_>>(), [true, false]);
}
