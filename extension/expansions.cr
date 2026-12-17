# Appended to the save-time check, with the two quoted placeholders replaced
# by the host. Read the compiler's untyped definitions, including uncalled
# methods, without instantiating any types or evaluating their bodies.
#
# Follow only canonical namespaces to avoid alias cycles. Generated methods
# and literals have both ends of their span collapsed onto the expansion
# site. Skip single-digit numbers, which have the same span in real source.
# A TypeNode has no location, so offer its declaration at the first such
# method. The host keeps any existing type declaration in preference.
# Escape raw JSON fields because Crystal literals also escape interpolation.
macro finished
  {% root = "MICROLITE_PROJECT_ROOT" %}
  {% marker = "MICROLITE_MACRO_RECORD" %}
  {% escapes = {"\"" => "\\\"", "\\" => "\\\\", "\n" => "\\n", "\t" => "\\t", "\r" => "\\r", "\b" => "\\b", "\f" => "\\f"} %}

  {% literals = %w(NumberLiteral StringLiteral BoolLiteral NilLiteral CharLiteral ArrayLiteral HashLiteral NamedTupleLiteral TupleLiteral RegexLiteral) %}
  {% layer = [@top_level] %}
  {% for depth in 0..16 %}
    {% nested = [] of TypeNode %}
    {% for type in layer %}
      {% owner = type == @top_level ? "" : type.name(generic_args: false).stringify %}
      {% constants = [] of Tuple(String, ASTNode) %}
      {% for key in type.constants %}
        {% child = type.constant(key) %}
        {% if child.is_a?(TypeNode) && child.name(generic_args: false).stringify == (owner.empty? ? key.stringify : owner + "::" + key.stringify) %}
          {% nested << child %}
        {% elsif literals.includes?(child.class_name) %}
          {% constants << {key.stringify, child} %}
        {% end %}
      {% end %}

      {% methods = type == @top_level ? type.methods : type.methods + type.class.methods %}
      {% emitted = false %}
      {% for entry in methods + constants %}
        {% method = entry.is_a?(Def) %}
        {% node = method ? entry : entry[1] %}
        {% file = node.filename %}
        {% if file && node.line_number && node.column_number && node.line_number == node.end_line_number && node.column_number == node.end_column_number && file.gsub(/\\/, "/").starts_with?(root) %}
          {% records = [] of Tuple(String, String) %}
          {% unless method %}
            {% value = node.stringify %}
            {% if value.size > 1 %}
              {% records << {owner, entry[0] + " = " + value} %}
            {% end %}
          {% else %}
            {% if !emitted && !owner.empty? %}
              {% kind = type.struct? ? "struct" : type.class? ? "class" : type.module? ? "module" : type.superclass == Enum ? "enum" : "" %}
              {% unless kind.empty? %}
                {% parent = type.superclass %}
                {% base = kind == "class" && parent && parent != Reference ? " < " + parent.name.stringify : "" %}
                {% prefix = type.abstract? && (kind == "class" || kind == "struct") ? "abstract " : "" %}
                {% records << {"", prefix + kind + " " + type.name.stringify + base + "; end"} %}
              {% end %}
              {% emitted = true %}
            {% end %}
            {% source = (node.visibility == :public ? "" : node.visibility.id.stringify + " ") + node.stringify %}
            {% records << {owner, source} %}
          {% end %}
          {% for record in records %}
            {% fields = [file, record[0], record[1]].map { |field| field.gsub(/[\x00-\x1f"\\]/) { |s| escapes[s] || "\\uFFFD" }.id } %}
            {% puts "#{marker.id}[\"#{fields[0]}\",#{node.line_number},#{node.column_number},\"#{fields[1]}\",\"#{fields[2]}\"]" %}
          {% end %}
        {% end %}
      {% end %}
    {% end %}
    {% layer = nested %}
  {% end %}
end
