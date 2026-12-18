require "compiler/crystal/syntax"

# Use Crystal's parser, independently of the server. Only direct calls on a
# parameter without a restriction or default qualify. Drop the whole binding
# if an assignment or block parameter can reuse its name anywhere in the body.
class Calls < Crystal::Visitor
  getter sites = Set(Tuple(Int32, Int32, String)).new
  @parameters = Set(String).new
  @calls = [] of Tuple(String, Crystal::Location, String)

  def visit(node : Crystal::Def)
    parameters = @parameters
    calls = @calls
    @parameters = Set(String).new
    @calls = [] of Tuple(String, Crystal::Location, String)
    node.args.each_with_index do |arg, i|
      @parameters << arg.name unless arg.default_value || arg.restriction || node.splat_index == i
    end
    node.body.accept self
    @calls.each do |name, loc, method|
      @sites << {loc.line_number, loc.column_number, method} if @parameters.includes?(name)
    end
    @parameters = parameters
    @calls = calls
    false
  end

  def visit(node : Crystal::Call)
    if (obj = node.obj.as?(Crystal::Var)) && (loc = node.name_location)
      @calls << {obj.name, loc, node.name}
    end
    true
  end

  def visit(node : Crystal::Assign | Crystal::OpAssign)
    @parameters.delete(node.target.as(Crystal::Var).name) if node.target.is_a?(Crystal::Var)
    true
  end

  def visit(node : Crystal::MultiAssign)
    node.targets.each { |target| @parameters.delete(target.name) if target.is_a?(Crystal::Var) }
    true
  end

  def visit(node : Crystal::Block)
    node.args.each { |arg| @parameters.delete(arg.name) }
    true
  end

  def visit(node)
    true
  end
end

abort "usage: untyped-receivers ROOT PROBES" unless ARGV.size == 2
File.read_lines(ARGV[1]).group_by { |row| row.partition(':')[0] }.each do |file, probes|
  next unless file.ends_with?(".cr")
  text = File.read(File.join(ARGV[0], file))
  lines = text.lines
  visitor = Calls.new
  Crystal::Parser.parse(text).accept visitor
  probes.each do |row|
    at, name = row.split(' ')
    _, line, column = at.split(':')
    # Convert one-based UTF-16 columns back to compiler code point columns.
    prefix = String.from_utf16(lines[line.to_i - 1].to_utf16[0, column.to_i - 1])
    puts row if visitor.sites.includes?({line.to_i, prefix.size + 1, name})
  end
end
