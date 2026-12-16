require "compiler/requires"
require "compiler/crystal/tools/typed_def_processor"

# Offline ground truth. Visit the compiler's typed definitions like
# 'crystal tool implementations', collecting dispatch at many sites in one pass.
class Targets < Crystal::Visitor
  include Crystal::TypedDefProcessor

  def collect(result)
    process_type result.program
    result.node.accept self
  end

  def visit(node : Crystal::Call)
    return true unless loc = node.name_location
    return true unless file = loc.filename.as?(String)
    return true unless node.name.matches?(/\A[a-z_][a-zA-Z0-9_]*[!?]?\z/)

    node.target_defs.try &.each do |d|
      target = d.name_location
      # Keep physical and macro targets separate. An expansion points at
      # a macro invocation, where the method name need not occur at all.
      origin = target.try(&.expanded_location) if target.try(&.filename).is_a?(Crystal::VirtualFile)
      puts({
        file, loc.line_number, loc.column_number, node.name, node.obj ? "receiver" : "implicit",
        target.try(&.filename).as?(String), target.try(&.line_number), target.try(&.column_number),
        origin.try(&.filename).as?(String), origin.try(&.line_number), origin.try(&.column_number),
      }.to_json)
    end
    true
  end

  def visit(node)
    true
  end
end

compiler = Crystal::Compiler.new
compiler.no_codegen = true
compiler.flags = ARGV[1..]
entry = File.expand_path(ARGV[0])
source = Crystal::Compiler::Source.new(entry, File.read(entry))
result = compiler.compile(source, "unused")
Targets.new.collect(result)
