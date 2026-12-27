; Colors for GraphQL. The grammar comes without any. Of two rules for the same part, the first one counts.

(comment) @comment
(string_value) @string
[(int_value) (float_value)] @number
[(boolean_value) (null_value)] @constant

[
  "query" "mutation" "subscription" "fragment" "on" "schema" "extend" "scalar" "type" "interface" "union" "enum" "input"
  "directive" "implements" "repeatable"
] @keyword

(directive "@" @attribute (name) @attribute)
(directive_definition "@" @attribute (name) @attribute)
(directive_location) @constant

(named_type (name) @type)
(scalar_type_definition (name) @type)
(object_type_definition (name) @type)
(interface_type_definition (name) @type)
(union_type_definition (name) @type)
(enum_type_definition (name) @type)
(input_object_type_definition (name) @type)
(scalar_type_extension (name) @type)
(object_type_extension (name) @type)
(interface_type_extension (name) @type)
(union_type_extension (name) @type)
(enum_type_extension (name) @type)
(input_object_type_extension (name) @type)

(operation_definition (name) @function)
(fragment_name (name) @function)
(field_definition (name) @property)
(field (name) @property)
(input_value_definition (name) @variable)
(argument (name) @variable)
(object_field (name) @variable)
(variable) @variable.special
(enum_value) @constant

["{" "}" "(" ")" "[" "]"] @punctuation.bracket
["!" "=" "|" "&" "..."] @operator
":" @punctuation.delimiter
