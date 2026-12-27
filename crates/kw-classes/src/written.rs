//! Which types a written type names, and how many of each.

use kw_core::classes::Amount;
use tree_sitter::{Node, Parser};

use crate::Language;
use crate::source::{Path, children, fields};

/// Deeper types are not followed.
const DEEPEST: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mention {
    pub path: Path,
    pub amount: Amount,
    /// Is the value one of these, or a container of them? Otherwise it only names the type, as a function does with its
    /// parameters.
    pub is_direct: bool,
}

/// How a container holds the element that one of its arguments names.
enum Container {
    First(Amount),
    Last(Amount),
    All,
    /// Its arguments are values.
    Values,
}

fn container(name: &str) -> Option<Container> {
    use Amount::{Many, One, Optional};
    Some(match name {
        // Java, Kotlin
        "List" | "ArrayList" | "LinkedList" | "Set" | "HashSet" | "LinkedHashSet" | "TreeSet" | "SortedSet"
        | "NavigableSet" | "EnumSet" | "Collection" | "Iterable" | "Iterator" | "Queue" | "Deque" | "ArrayDeque"
        | "PriorityQueue" | "Stack" | "Vector" | "Stream" | "CopyOnWriteArrayList" | "MutableList" | "MutableSet"
        | "MutableCollection" | "Sequence" | "Flow" | "Flux" | "Page" | "Slice" | "SharedFlow" | "MutableSharedFlow"
        // C#
        | "IEnumerable" | "ICollection" | "IList" | "IReadOnlyList" | "IReadOnlyCollection" | "ISet" | "ImmutableList"
        | "ImmutableArray" | "ObservableCollection" | "IQueryable" | "DbSet" | "IAsyncEnumerable"
        // TypeScript
        | "Array" | "ReadonlyArray" | "ReadonlySet" | "Observable"
        // Swift
        | "ArraySlice" | "ContiguousArray" | "AnyPublisher" | "AsyncStream" | "AsyncThrowingStream"
        | "PassthroughSubject" | "CurrentValueSubject"
        // Python
        | "list" | "set" | "frozenset" | "deque" | "MutableSequence" | "AbstractSet" | "Generator" | "AsyncIterator"
        | "AsyncIterable" | "FrozenSet"
        // C++
        | "vector" | "unordered_set" | "multiset" | "array" | "forward_list" | "span"
        // Rust
        | "Vec" | "VecDeque" | "BTreeSet" | "BinaryHeap" | "IndexSet" | "SmallVec" => Container::First(Many),
        "Map" | "HashMap" | "LinkedHashMap" | "TreeMap" | "SortedMap" | "NavigableMap" | "ConcurrentHashMap"
        | "EnumMap" | "MutableMap" | "Multimap" | "Dictionary" | "IDictionary" | "IReadOnlyDictionary"
        | "ConcurrentDictionary" | "ImmutableDictionary" | "Record" | "ReadonlyMap" | "WeakMap" | "dict" | "Dict"
        | "Mapping" | "MutableMapping" | "OrderedDict" | "defaultdict" | "DefaultDict" | "map" | "unordered_map"
        | "multimap" | "BTreeMap" | "IndexMap" => Container::Last(Many),
        "Optional" | "Nullable" | "Maybe" | "optional" | "Option" => Container::First(Optional),
        "Future" | "CompletableFuture" | "CompletionStage" | "Mono" | "Supplier" | "Provider" | "Lazy"
        | "ObjectProvider" | "AtomicReference" | "WeakReference" | "SoftReference" | "ThreadLocal" | "Deferred"
        | "StateFlow" | "MutableStateFlow" | "LiveData" | "MutableLiveData" | "Task" | "ValueTask" | "Promise"
        | "Readonly" | "Partial" | "Required" | "NonNullable" | "Awaited" | "Final" | "ClassVar" | "Annotated"
        | "Awaitable" | "Type" | "type" | "reference_wrapper" | "atomic" | "unique_ptr" | "shared_ptr" | "weak_ptr"
        | "Box" | "Rc" | "Arc" | "Weak" | "Cell" | "RefCell" | "Mutex" | "RwLock" | "OnceLock" | "OnceCell" | "LazyLock"
        | "LazyCell" | "Pin" | "ManuallyDrop" | "Result" | "WeakRef" => Container::First(One),
        "Cow" => Container::Last(One),
        "tuple" | "Tuple" | "pair" | "ValueTuple" | "Union" => Container::All,
        "Literal" => Container::Values,
        _ => return None,
    })
}

fn is_nothing(text: &str) -> bool {
    matches!(text, "None" | "null" | "undefined")
}

/// `A | B | C` is a tree as deep as it is long.
fn one_of(union: Node<'_>) -> Vec<Node<'_>> {
    let (mut open, mut all) = (vec![union], Vec::new());
    while let Some(node) = open.pop() {
        match node.kind() {
            "union_type" | "binary_operator" | "disjunctive_normal_form_type" => {
                open.extend(children(node).into_iter().rev())
            }
            _ => all.push(node),
        }
    }
    all
}

pub(crate) struct Types<'s> {
    language: Language,
    text: &'s str,
    found: Vec<Mention>,
    depth: usize,
}

/// The types that this one names.
pub(crate) fn mentions(language: Language, text: &str, node: Node<'_>) -> Vec<Mention> {
    let mut types = Types { language, text, found: Vec::new(), depth: 0 };
    types.visit(node, Amount::One, true);
    types.found
}

/// The type itself, without its arguments.
pub(crate) fn mention(language: Language, text: &str, node: Node<'_>) -> Option<Mention> {
    mentions(language, text, node).into_iter().next()
}

impl Types<'_> {
    fn written(&self, node: Node<'_>) -> &str {
        self.text.get(node.byte_range()).unwrap_or_default()
    }

    fn each(&mut self, node: Node<'_>, amount: Amount, is_direct: bool) {
        for child in children(node) {
            self.visit(child, amount, is_direct);
        }
    }

    fn visit(&mut self, node: Node<'_>, amount: Amount, is_direct: bool) {
        if self.depth >= DEEPEST {
            return;
        }
        self.depth += 1;
        self.look_at(node, amount, is_direct);
        self.depth -= 1;
    }

    fn look_at(&mut self, node: Node<'_>, amount: Amount, is_direct: bool) {
        match node.kind() {
            "type_identifier"
            | "identifier"
            | "scoped_type_identifier"
            | "nested_type_identifier"
            | "nested_identifier"
            | "qualified_name"
            | "alias_qualified_name"
            | "qualified_identifier"
            | "qualified_type"
            | "attribute"
            | "member_expression"
            | "scoped_identifier"
            | "user_type"
            | "generic_type"
            | "generic_name"
            | "template_type"
            | "subscript"
            | "name"
            | "relative_name"
            | "constant"
            | "scope_resolution" => self.name(node, amount, is_direct),
            "array_type" | "slice_type" => {
                match node.child_by_field_name("element").or_else(|| node.child_by_field_name("type")) {
                    Some(element) => self.visit(element, amount.and(Amount::Many), is_direct),
                    None => self.each(node, amount.and(Amount::Many), is_direct),
                }
            }
            "nullable_type" | "optional_type" => self.each(node, amount.and(Amount::Optional), is_direct),
            "union_type" | "binary_operator" | "disjunctive_normal_form_type" => {
                let any = one_of(node);
                let has_nothing = any.iter().any(|one| is_nothing(self.written(*one).trim()));
                let amount = if has_nothing { amount.and(Amount::Optional) } else { amount };
                for one in any {
                    self.visit(one, amount, is_direct);
                }
            }
            "map_type" => {
                if let Some(key) = node.child_by_field_name("key") {
                    self.visit(key, Amount::One, false);
                }
                if let Some(value) = node.child_by_field_name("value") {
                    self.visit(value, amount.and(Amount::Many), is_direct);
                }
            }
            "dictionary_type" => {
                if let [key, value] = children(node)[..] {
                    self.visit(key, Amount::One, false);
                    self.visit(value, amount.and(Amount::Many), is_direct);
                }
            }
            "function_type"
            | "object_type"
            | "conditional_type"
            | "lookup_type"
            | "type_predicate"
            | "struct_type"
            | "interface_type"
            | "constructor_type"
            | "function_pointer_type"
            | "function_declarator" => {
                self.each(node, Amount::One, false);
            }
            // Neither the name of a parameter nor `Item` in `Iterator<Item = Order>` is a type.
            "type_binding"
            | "required_parameter"
            | "optional_parameter"
            | "parameter"
            | "parameter_declaration"
            | "tuple_element"
            | "formal_parameter"
            | "field_declaration"
            | "optional_parameter_declaration"
                if node.child_by_field_name("type").is_some() =>
            {
                if let Some(of) = node.child_by_field_name("type") {
                    self.visit(of, amount, is_direct);
                }
            }
            "string" if self.language == Language::Python => self.quoted(node, amount, is_direct),
            "type_query" | "literal_type" | "string" | "annotation" | "marker_annotation" | "attribute_list"
            | "predefined_type" | "primitive_type" | "lifetime" | "comment" | "line_comment" | "block_comment"
            | "this_type" | "simple_identifier" | "type_modifiers" | "integer" | "call" => {}
            _ => self.each(node, amount, is_direct),
        }
    }

    /// `"Order | None"`, which Python allows where a class does not exist yet.
    fn quoted(&mut self, node: Node<'_>, amount: Amount, is_direct: bool) {
        let text = self.written(node).trim_matches(['"', '\'']).to_owned();
        let mut parser = Parser::new();
        let is_ready = parser.set_language(&tree_sitter_python::LANGUAGE.into()).is_ok();
        let Some(tree) = is_ready.then(|| parser.parse(&text, None)).flatten() else { return };
        if tree.root_node().has_error() {
            return;
        }
        let mut inner = Types { language: self.language, text: &text, found: Vec::new(), depth: self.depth };
        inner.visit(tree.root_node(), amount, is_direct);
        self.found.append(&mut inner.found);
    }

    /// The names of a dotted type, and the arguments of the last one that has any.
    fn parts<'t>(&self, node: Node<'t>, left: usize, names: &mut Path, arguments: &mut Vec<Node<'t>>) {
        let Some(left) = left.checked_sub(1) else { return };
        match node.kind() {
            "type_identifier"
            | "identifier"
            | "simple_identifier"
            | "namespace_identifier"
            | "package_identifier"
            | "property_identifier"
            | "name"
            | "constant"
            | "crate"
            | "self"
            | "super" => names.push(self.written(node).to_owned()),
            "type_arguments" | "type_argument_list" | "template_argument_list" => *arguments = children(node),
            "type_parameter" if self.language == Language::Python => *arguments = children(node),
            "annotation" | "marker_annotation" | "bracketed_type" | "comment" => {}
            "subscript" => {
                if let Some(value) = node.child_by_field_name("value") {
                    self.parts(value, left, names, arguments);
                }
                *arguments = fields(node, "subscript");
            }
            _ => {
                // `::a::B` begins at the outermost space.
                let is_rooted = match node.kind() {
                    "qualified_identifier" | "scoped_type_identifier" | "scoped_identifier" | "scope_resolution" => {
                        self.written(node).starts_with("::")
                    }
                    "qualified_name" => self.language == Language::Php && self.written(node).starts_with('\\'),
                    // `namespace\Order` of PHP.
                    "relative_name" => {
                        names.push("namespace".to_owned());
                        false
                    }
                    _ => false,
                };
                if is_rooted && names.is_empty() {
                    names.push(String::new());
                }
                for child in children(node) {
                    self.parts(child, left, names, arguments);
                }
            }
        }
    }

    fn name(&mut self, node: Node<'_>, amount: Amount, is_direct: bool) {
        let (mut path, mut arguments) = (Path::new(), Vec::new());
        self.parts(node, DEEPEST, &mut path, &mut arguments);
        if self.language == Language::CSharp && self.written(node).starts_with("global::") {
            path[0] = String::new();
        }
        // `Order.Type` is the class and not one of its values.
        let is_meta = self.language == Language::Swift
            && path.len() > 1
            && path.last().is_some_and(|last| last == "Type" || last == "Protocol");
        if is_meta {
            path.pop();
        }
        let is_direct = is_direct && !is_meta;
        let container = path.last().and_then(|name| container(name));
        if !path.is_empty() && !is_nothing(&path.join(".")) {
            self.found.push(Mention { path, amount, is_direct });
        }
        let last = arguments.len().saturating_sub(1);
        for (index, argument) in arguments.into_iter().enumerate() {
            let held = match container {
                Some(Container::First(held)) if index == 0 => Some(held),
                Some(Container::Last(held)) if index == last => Some(held),
                Some(Container::All) => Some(Amount::One),
                Some(Container::Values) => continue,
                _ => None,
            };
            match held {
                Some(held) => self.visit(argument, amount.and(held), is_direct),
                None => self.visit(argument, Amount::One, false),
            }
        }
    }
}
