-- Run in a clean Neovim with microlite on PATH. Use a disposable project.
local root = vim.fn.tempname()
vim.fn.mkdir(root .. '/src', 'p')
vim.fn.writefile({ 'name: sample', 'version: 0.1.0' }, root .. '/shard.yml')
local lib = root .. '/src/animals.cr'
vim.fn.writefile({
  'abstract class Animal', '  abstract def speak : String', 'end',
  'class Dog < Animal', '  def wag; end', '  def speak; "woof"; end', 'end',
  'class Cat < Animal', '  def speak; "meow"; end', 'end',
}, lib)
local view = root .. '/card.ecr'
vim.fn.writefile({ '<%= pet.speak %>' }, view)
local main = root .. '/src/main.cr'
vim.fn.writefile({
  'require "./animals"', 'def greet(pet)', '  pet.wag', '  pet.speak', 'end',
  'def show(pet : Animal)', '  pet.speak', '  ECR.render("card.ecr")', 'end',
}, main)

vim.cmd('filetype on')
vim.filetype.add({ extension = { ecr = 'ecr' } })
vim.lsp.config('microlite', {
  cmd = { 'microlite', '--stdio' },
  filetypes = { 'crystal', 'ecr' },
  root_markers = { '.microlite.json', 'shard.yml', '.git' },
})
vim.lsp.enable('microlite')
vim.cmd.edit(vim.fn.fnameescape(main))
local buf = vim.api.nvim_get_current_buf()
assert(vim.bo.filetype == 'crystal', 'Unexpected filetype: ' .. vim.bo.filetype)
local client
assert(vim.wait(15000, function()
  client = vim.lsp.get_clients({ bufnr = buf, name = 'microlite' })[1]
  return client and client.initialized
end), 'Microlite did not attach')
assert(vim.uv.fs_realpath(client.root_dir) == vim.uv.fs_realpath(root), client.root_dir)
assert(client:supports_method('textDocument/implementation'))
local function expect(method, line, rows, column)
  local reply, err = client:request_sync('textDocument/' .. method, {
    textDocument = vim.lsp.util.make_text_document_params(buf),
    position = { line = line, character = column or 7 },
  }, 15000, buf)
  assert(reply and not reply.err, vim.inspect(reply and reply.err or err))
  local actual = {}
  for _, loc in ipairs(reply.result) do
    assert(vim.uv.fs_realpath(vim.uri_to_fname(loc.uri)) == vim.uv.fs_realpath(lib), loc.uri)
    table.insert(actual, loc.range.start.line)
  end
  table.sort(actual)
  assert(vim.deep_equal(actual, rows), method .. ': ' .. vim.inspect(actual))
end
expect('definition', 6, { 1 })
expect('implementation', 6, { 5, 8 })
expect('implementation', 3, { 5 })
vim.api.nvim_buf_set_lines(buf, 2, 3, false, { '' })
expect('implementation', 3, { 5, 8 })
assert(vim.bo.modified)
vim.cmd.edit(vim.fn.fnameescape(view))
buf = vim.api.nvim_get_current_buf()
assert(vim.bo.filetype == 'ecr')
assert(vim.wait(5000, function() return vim.lsp.buf_is_attached(buf, client.id) end))
expect('definition', 0, { 1 }, 10)
expect('implementation', 0, { 5, 8 }, 10)
client:stop()
assert(vim.wait(5000, function() return client:is_stopped() end))
print('Neovim passed definition, implementation, unsaved structural edits and ECR')
