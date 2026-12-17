macro expose(pattern)
  {% for part, i in pattern.expressions %}
    {% if part.is_a?(Call) %}
      def self.generated_{{i}}_{{part.name}}; end
    {% else %}
      def self.generated_{{i}}_{{part.class_name.id}}; end
    {% end %}
  {% end %}
end
class Example
  expose "#{timestamp} - #{source(after: ": ")}#{message}" \
         "#{data(before: ", ")}#{exception}"
end
