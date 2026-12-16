# Appended to the save-time check, with the two quoted placeholders replaced
# by the host. Read the compiler's untyped definitions, including uncalled
# methods, without instantiating any types or evaluating their bodies.
#
# Follow only canonical namespaces to avoid alias cycles. Generated methods
# have both ends of their source span collapsed onto the expansion site.
# A TypeNode has no location, so offer its declaration at the first such
# method. The host keeps any existing type declaration in preference.
# Escape raw JSON fields because Crystal literals also escape interpolation.
macro finished
  {% root = "UVITE_PROJECT_ROOT" %}
  {% marker = "UVITE_MACRO_RECORD" %}
  {% escapes = {"\"" => "\\\"", "\\" => "\\\\", "\n" => "\\n", "\t" => "\\t", "\r" => "\\r", "\b" => "\\b", "\f" => "\\f"} %}

  {% layer = [@top_level] %}
  {% for depth in 0..16 %}
    {% nested = [] of TypeNode %}
    {% for type in layer %}
      {% owner = type == @top_level ? "" : type.name(generic_args: false).stringify %}
      {% for key in type.constants %}
        {% child = type.constant(key) %}
        {% if child.is_a?(TypeNode) && child.name(generic_args: false).stringify == (owner.empty? ? key.stringify : owner + "::" + key.stringify) %}
          {% nested << child %}
        {% end %}
      {% end %}

      {% methods = type == @top_level ? type.methods : type.methods + type.class.methods %}
      {% emitted = false %}
      {% for m in methods %}
        {% file = m.filename %}
        {% if file && m.line_number && m.column_number && m.line_number == m.end_line_number && m.column_number == m.end_column_number && file.gsub(/\\/, "/").starts_with?(root) %}
          {% records = [] of Tuple(String, String) %}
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
          {% source = (m.visibility == :public ? "" : m.visibility.id.stringify + " ") + m.stringify %}
          {% records << {owner, source} %}
          {% for record in records %}
            {% fields = [file, record[0], record[1]].map { |field| field.gsub(/[\x00-\x1f"\\]/) { |s| escapes[s] || "\\uFFFD" }.id } %}
            {% puts "#{marker.id}[\"#{fields[0]}\",#{m.line_number},#{m.column_number},\"#{fields[1]}\",\"#{fields[2]}\"]" %}
          {% end %}
        {% end %}
      {% end %}
    {% end %}
    {% layer = nested %}
  {% end %}
end
