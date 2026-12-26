# Classes

In short:

- A diff of classes, members, and relations instead of lines.
- It says only what the source says, and names what it cannot read.

A diff class by class: which classes, members, and relations are new, gone, or different. <!-- sync: crates/kw-core/src/classes.rs::compare --> `kw classes` prints it, and the review of changes draws it instead of the lines when the user switches to it. "Classes" at the top of the window goes there directly.

## Languages

- Java, Kotlin, C#, TypeScript and JavaScript, Python, C++, Rust, and Go. <!-- sync: crates/kw-classes/src/lib.rs::Language --> Each has its own rules for names, packages, and imports.
- Code of a file outside of every class stands in a class for the file.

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
- Any class can be found by name and shown with what is around it, also when nothing has changed.
- It is moved and magnified as described in [the window](window.md#agents-tab). <!-- sync: crates/kw-gui/src/ground.rs::Ground -->
- When it becomes smaller while somebody looks at its end, it moves back into sight.
- What the picture leaves out is said above it. <!-- sync: crates/kw-gui/src/classes.rs::ClassView -->

## When it is read

Only while somebody looks at it, again when the working tree changes, and then with a pause of at least two seconds, or five times as long as the last answer took. <!-- sync: crates/kw-gui/src/classes.rs::PAUSE -->
