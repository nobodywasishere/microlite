module Catalog
  annotation Internal
  end

  enum Kind
    Foo
    Bar
    Baz
  end

  alias MaybeName = String?

  LIMIT = 3

  KINDS = [Kind::Foo, Kind::Bar, Kind::Baz]

  DEFAULT_KIND = Kind::Foo

  LABELS = {Kind::Foo => "first", Kind::Bar => "second"}

  module Named
    def name : String
      "item"
    end
  end

  module Enabled
    def enabled?
      true
    end
  end

  abstract class Base
    abstract def kind : Kind
  end

  @[Internal]
  class Entry < Base
    include Named
    extend Enabled

    @@count = 0
    @kind : Kind

    def initialize(@title : String, @kind = DEFAULT_KIND)
      @@count += 1
    end

    def kind : Kind
      @kind
    end

    def title
      @title
    end

    def self.count
      @@count
    end

    def name : String
      prefix = super
      "#{prefix} #{@title}"
    end

    macro flag(method)
      def {{method.id}}? : Bool
        true
      end
    end

    flag :visible

    def describe(prefix = "title", *, limit : Int32 = LIMIT)
      text = "#{prefix} 🌒 #{title}"
      {text, limit}
    end

    def render
      row = describe(limit: 2)
      caption, width = row
      {caption, width}
    end
  end

  struct Box(T)
    def initialize(@value : T)
    end

    def value : T
      @value
    end
  end

  def self.identity(item : T) : T forall T
    item
  end

  def self.inspect_kind(kind : Kind)
    case kind
    when .foo?
      "foo"
    when .bar?, .baz?
      "other"
    end
  end

  def self.visit(entry : Entry, &block : Entry -> String)
    yield entry
  end

  def self.loose(raw)
    copy = raw
    copy
  end

  def self.describe(value : Int32)
    value
  end

  def self.describe(value : String)
    value
  end

  def self.run(input : String | Int32, name : MaybeName)
    kind = Kind::Foo
    entry = Entry.new("hello", kind)
    boxed = Box(Entry).new(entry)
    item = boxed.value
    heading = item.title
    first_kind = KINDS[0]
    titles = LABELS
    limit = LIMIT
    list = [entry]
    list.each do |member|
      current = member.kind
      checked = current.bar?
    end
    list.map { |element| element.name }
    list.map(&.title)
    called = visit(entry) { |target| target.title }
    inferred = identity(entry)
    label = case kind
            when .foo?
              entry.name
            when .bar?
              entry.title
            else
              called
            end
    visible = entry.visible?
    enabled = Entry.enabled?
    number = Entry.count
    copied = input.is_a?(String) ? describe(input) : describe(input)
    chosen = if name
               name
             else
               label
             end
    begin
      output = chosen
    rescue ex : Exception
      output = ex
    ensure
      clean = true
    end
    output
  end
end

sample = Catalog::Entry.new("top", Catalog::Kind::Bar)
Catalog.visit(sample) { |value| value.title }
Catalog.inspect_kind(sample.kind)
Catalog.run("ok", nil)

module Catalog
  FLAGS = {enabled: true, limit: 4}

  RANGE = 1..4

  CODE = :ok

  LETTER = 'A'

  private def self.normalize(text : String)
    text
  end

  def self.format(person label : String, *parts : Int32, **options)
    {label, parts, options}
  end

  def self.transform(value : String?, fresh : Bool = false)
    fallback = "none"
    if active = value
      result = normalize(active)
    else
      result = fallback
    end
    unless fresh
      result = fallback
    end
    result
  end

  def self.summarize(entries : Array(Entry))
    labels = [] of String
    index = 0
    while index < entries.size
      element = entries[index]
      labels << element.name
      index += 1
    end
    labels
  end

  def self.more(initial : Entry)
    item = initial
    name = item.title
    tag = {name: name, kind: item.kind}
    tagged = tag[:kind]
    items = [item]
    groups = [{item, name}]
    groups.each do |(record, description)|
      copy = description
      target = record
    end
    callback = ->(arg : Entry) { arg.name }
    processed = callback.call(initial)
    shown = transform(name)
    formatted = format(name, 1, 2, short: true)
    range = RANGE
    kind_code = CODE
    letter = LETTER
    settings = FLAGS
    converted = item.as(Base)
    lifted = item.as?(Named)
    text = "#{name}"
    result = {processed, shown, formatted}
    result
  end
end

Catalog.more(sample)
Catalog.summarize([sample])

lib Native
  fun adjust(amount : Int32) : Int32
end

fun exposed(num : Int32) : Int32
  Native.adjust(num)
end

module Catalog
  def self.raw_copy(num : Int32)
    address = pointerof(num)
    bytes = sizeof(Int32)
    aligned = alignof(Int32)
    target = uninitialized Int32
    target = num
    adjusted = exposed(target)
    {address, bytes, aligned, adjusted}
  end

  class Shelf
    def initialize(@stored : Entry)
    end

    def [](index : Int32) : Entry
      @stored
    end

    def []=(index : Int32, value : Entry)
      @stored = value
    end

    def change(replacement : Entry)
      self[0] = replacement
      self[0].title
    end
  end

  def self.iterate(entries : Array(Entry))
    cursor = 0
    until cursor == entries.size
      picked = entries[cursor]
      cursor += 1
      next unless picked.visible?
      break if picked.kind.foo?
    end
    cursor
  end

  def self.exhaustive(choice : Kind)
    case choice
    in .foo?
      "first"
    in .bar?
      "middle"
    in .baz?
      "last"
    end
  end

  def self.present(maybe : Entry?)
    return unless maybe
    title = maybe.title
    summary = <<-TEXT
      Title: #{title}
      Category: #{exhaustive(maybe.kind)}
      TEXT
    summary
  end

  def self.unicode(étagère : Shelf)
    entrée = étagère[0]
    entrée.title
  end
end

holder = Catalog::Shelf.new(sample)
holder.change(sample)
Catalog.unicode(holder)
Catalog.iterate([sample])
Catalog.present(sample)
