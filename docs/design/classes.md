# Classes

In short:

- A diff of classes, members, and relations instead of lines.
- It says only what the source says, and names what it cannot read.

A diff class by class: which classes, members, and relations are new, gone, or different. <!-- sync: crates/kw-core/src/classes.rs::compare --> `kw classes` prints it, and the review of changes draws it instead of the lines when the user switches to it. The command "Class diagram of the changes" opens it for the selected worktree, and the Classes switch and "Show changes as a class diagram first" setting apply to both the review and [All changes](overlay.md).

## Languages

- Java, Kotlin, C#, TypeScript, JavaScript with JSX, Python, C++, Rust, Go, Swift, PHP, and Ruby. <!-- sync: crates/kw-classes/src/lib.rs::Language --> Each has its own rules for names, packages, and imports.
- Code of a file outside of every class stands in a class for the file.
- Extensions of Swift, parts of a class of Ruby, and what an older file of JavaScript gives to a `prototype` belong to their class, also from another file. <!-- sync: crates/kw-classes/src/source.rs::Detached -->
- One namespace of PHP that a file declares several times has imports of its own each time. <!-- sync: crates/kw-classes/src/source.rs::Import -->
- A trait of PHP and a module of Ruby count as supertypes of the classes that take them in. A module of Ruby that only holds classes together is no class.
- In JavaScript and Ruby no type can be written for a field. There `new Line()` and `Line.new` say what it holds, in the constructor, too. In other languages a field without a written type says nothing.
- A function of JavaScript is a class when the same file gives it a prototype. `require` and `module.exports` are followed like imports. `module.exports = { Order: Real }` gives `Real`, also when the file has an `Order` that it keeps. A name taken out of `require` or an `import` means the class of that name in the file also when the module is not seen to give it, because a file can do that in ways that are not read. `api.Child` gets no line then.
- `SHOP.Order = class {}` is a class with the name of its object, for the file that it is in. `window` and `globalThis` are left out of names.
- Where `order.js` stands beside `order.ts` or `order.d.ts`, an import means the one with types, and `order.js` for what that does not have. That holds also for what they give on with `export { Order } from`, a name that such a file has not itself. `export =` is read like `module.exports`. A class without a name that a file exports is called `default`.
- Swift: `import struct Shop.Order` brings only that type. What is `private`, or internal to another target, is not taken for what another file names. Targets come from `Package.swift`, with the folder, the `sources`, and the `exclude` that it names, also beside its own. Those whose name or folder the manifest makes up, as with a constant, are not read, and of one manifest only the first 2,000 targets and paths. <!-- sync: crates/kw-classes/src/source.rs::Reach --> <!-- sync: crates/kw-classes/src/projects.rs::MOST_PATHS=2_000 -->

### What is not read

- **JavaScript.** Which of `order.mjs` and `order.cjs` beside each other is meant, also where `package.json` names one for `import` and one for `require`, and which of `order.js` and `order/index.js`, types in comments (JSDoc), classes declared inside of an `if`, files that stand in a function as a whole, an object such as `SHOP` in another file, what a file gives to the prototype of a class that it does not import, mixins such as `extends Loud(Base)` and `Object.assign(Order.prototype, Loud)`, what a file gives away last under a name when it has it both from `require` and from itself or from all of another module, and files that end with `.min.js`.
- **Swift.** What a macro writes. Files outside of every target count as one module when the manifest names its targets as plain text, but those that a target leaves out or does not name in its `sources` are apart.
- **PHP.** Types in comments such as `@var Line[]`, classes without a name, and classes declared inside of an `if` or a function. A class written with other capitals than its declaration is not found. The parser does not know a parameter that is `readonly` without `public` or the like, and names the file.
- **Ruby.** Whatever only exists while the program runs: `define_method`, `class_eval`, `Order.include(Loud)` from outside, and what Rails makes of `has_many`. What stands inside of an `if` in a class is not read either, and neither is `def Order.make` inside of another class or module. A name is not looked for in an included module that only holds classes together. `prepend` counts as `include` in the same place, and what `module_function` names is shown only as what the module gives by itself, without the private copy for those who include it. Full names of more than 500 letters are cut, and the file is named. <!-- sync: crates/kw-classes/src/languages/ruby.rs::LONGEST=500 -->
- A package of JavaScript or TypeScript is found by its longest name that fits, and its file by `exports` or `main` of its `package.json`. The same `exports` give its parts, such as `shop/order`, under every condition, for `require` and for `import` each its own ones first, and only what is `null` or an empty list there, for all or for the form that is asked for, is not looked for. `shop/order` and `shop/order.js` can be two parts. For TypeScript, `types` counts as well, in the order that is written, and it goes on after a `null` when something else there fits, as TypeScript itself does. <!-- sync: crates/kw-classes/src/projects.rs::chosen --> When a file is still to be built, or `exports` say nothing about it, it is looked for in the folder and in `src`: not everybody who finds modules reads `exports`. TypeScript takes `src/index.ts` before what `exports` name for the package itself, because that is mostly built from it. When several packages of one name have such a file, the one with the most folders in common with the importing file is meant, and without one such no line is drawn.
- Parts of one class of Ruby count as one within the folder of a `Gemfile` or a gemspec, and without one only where a file is in the folder of the first one or further in, or the other way around. The same folder, or that of a `composer.json`, says which of several classes of one name is meant, and which module `class Shop::Order` is in. <!-- sync: crates/kw-classes/src/projects.rs::Projects -->
- In one place of a type with more than 200 supertypes the others are left out, and the file is named. Of a type in many places 200 different ones are looked through for the names in it. <!-- sync: crates/kw-classes/src/source.rs::MOST_SUPERS=200 -->

## Only what the source says

- Relations come from declarations: supertypes, fields, parameters, and results.
- A name that cannot be traced to one class is listed as unresolved, and no line is drawn for it.
- Calls inside of a body are not followed.
- Files that cannot be parsed completely are named.

## A process of its own

- The daemon starts `kw read-classes` for each question. <!-- sync: crates/kw/src/classes.rs::ClassProcess -->
- The memory is given back with its end, and a parser that crashes on some file takes no terminal with it. It runs with less priority and at most four threads, one question at a time, and is ended after 60 seconds.
- A file that keeps a parser busy for more than three seconds is given up and named in the report. <!-- sync: crates/kw-classes/src/lib.rs::Patient -->
- Nothing is kept between two questions.

## Both sides

Before and after are read from git and from the disk, each file that stayed the same only once. <!-- sync: crates/kw-git/src/sources.rs::SourceFile -->

## Limits

- 30,000 files, those nearest to the changes first, files up to 1 MiB, and 300 classes, changed ones first.
- What is left out is counted, except for files that are too large. <!-- sync: crates/kw-core/src/classes.rs::MOST_CLASSES=300 -->

## Picture

- Supertypes stand above, wide rows are divided, and lines from one class share their way. <!-- sync: crates/kw-core/src/classes/layout.rs::arrange -->
- A changed class lists its changed members and counts the others.
- A click on a class or a member goes to its lines.
- A conflict comparison asks for classes changed, or with a changed relation, in its fixed file set and their neighbours before the 300-class limit, shows them in the picture, keeps its member jumps within that set, says so when a click leads to another file while a rename that the other side finds can still bring that file in, hides the class finder, and limits what it looks around to that set; rename sources and destinations found on either side join the set before the query and lines are filtered. A failed uncommitted member lookup clears the pending jump, an unreadable setting lets a class switch change the view locally while saying why it was not saved, and an empty conflict diagram says only that no class changed in its files instead of naming the hidden finder. A changed relation keeps a class in the fixed set when either end of the relation touches it, a class answer for an older fixed set is discarded and asked again at once when rename aliases widen it, bypassing the rest after the previous answer, and an unchanged fixed set asks nothing, and the widened main answer asks the selected class's neighbours again.
- Any class can be found by name and shown with what is around it, also when nothing has changed.
- It is moved and magnified as described in [the window](window.md#agents-tab). <!-- sync: crates/kw-gui/src/ground.rs::Ground -->
- When it becomes smaller while somebody looks at its end, it moves back into sight.
- [All changes](overlay.md) together are drawn in the same way, with their names. <!-- sync: crates/kw-gui/src/diagram.rs::Drawing -->
- What the picture leaves out is said above it. <!-- sync: crates/kw-gui/src/classes.rs::ClassView -->

## When it is read

Only while somebody looks at it, again when the working tree changes, and then with a pause of at least two seconds, or five times as long as the last answer took. <!-- sync: crates/kw-gui/src/classes.rs::PAUSE -->
