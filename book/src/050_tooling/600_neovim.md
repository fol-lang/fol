# Neovim & Editor Integration

Editor integration has two separate pieces:

- Tree-sitter for syntax highlighting, folds, indents, textobjects, injections, and tags
- LSP (`fol tool lsp`) for diagnostics, live proof goals, assembly inlays, code lenses, and semantic navigation

## Quick Setup (`fol tool editor-setup`)

Generate a ready-to-drop configuration for Neovim, Helix, Zed, or VSCode:

```console
$ fol tool editor-setup nvim --out ~/.config/nvim/after/plugin
$ fol tool editor-setup helix --out ~/.config/helix
$ fol tool editor-setup zed --out ./fol-zed-extension
$ fol tool editor-setup vscode --out .
```

The Neovim config registers the `.fol` filetype, enables
`fol tool lsp` for `.fol` files and for the `.asm` files of FOL packages,
activates inlay hints and code lenses on attach, and defines
`:FolGoals` — a live right-hand split that updates proof goals (`fol/goals`)
as you move through `prf { ... }` blocks.

## LSP Setup

The language server command is:

```lua
vim.lsp.config("fol", {
  cmd = { "fol", "tool", "lsp" },
  filetypes = { "fol", "asm" },
  root_dir = function(bufnr, on_dir)
    local name = vim.api.nvim_buf_get_name(bufnr)
    local fol_root = vim.fs.root(bufnr, { "fol.work.yaml", "build.fol" })
    if fol_root then
      on_dir(fol_root)
      return
    end
    if name:match("%.asm$") then
      return
    end
    on_dir(vim.fs.root(bufnr, { ".git" }) or vim.fs.dirname(name))
  end,
})

vim.lsp.enable("fol")
```

Also ensure Neovim recognizes `.fol` files:

```lua
vim.filetype.add({
  extension = { fol = "fol" },
})
```

## Tree-sitter Setup

Every release from 0.10.1 on has the generated bundle as
`fol-tree-sitter-v<version>.tar.gz`. Unpack it into the folder where the
generated `fol.lua` looks for it, and compile the parser there. This needs a C
compiler:

```text
mkdir -p ~/.local/share/nvim/fol/tree-sitter/parser
cd ~/.local/share/nvim/fol/tree-sitter
curl -L https://github.com/fol-lang/fol/releases/download/v<version>/fol-tree-sitter-v<version>.tar.gz | tar xz
cc -shared -fPIC -O2 -Isrc src/parser.c -o parser/fol.so
```

With the `tree-sitter` CLI, `fol tool tree generate <folder>` makes the same
bundle from the compiler that you have. Helix uses it as well; the
`languages.toml` that `fol tool editor-setup helix` writes says how.

`fol.lua` adds that folder to `runtimepath`. Neovim then finds
`parser/fol.so` and the queries in `queries/fol/` and highlights `.fol` files
without a plugin. In your own configuration this is enough:

```lua
vim.opt.runtimepath:append(vim.fn.stdpath("data") .. "/fol/tree-sitter")

vim.api.nvim_create_autocmd("FileType", {
  pattern = "fol",
  callback = function(ev)
    vim.treesitter.start(ev.buf, "fol")
  end,
})
```

`fol.lua` also registers the folder with `nvim-treesitter` when that plugin is
installed, on its `main` and on its `master` branch, so `:TSInstall fol` can
compile the parser in place of the `cc` line.

The bundle holds these queries:

- `highlights.scm`
- `locals.scm`
- `symbols.scm`
- `folds.scm`
- `indents.scm`
- `textobjects.scm`
- `injections.scm`
- `tags.scm`

## Practical Model

Tree-sitter provides:

- highlight captures
- locals captures
- symbol-style structure queries

LSP provides:

- diagnostics
- hover
- definitions
- references
- rename for same-file local and current-package top-level symbols
- semantic tokens
- document symbols
- proof goals (`fol/goals`, below), theorem hovers with the statement and
  the axioms a proof rests on, and tactic and lemma completion inside `prf { }`

So the normal editor shape is:

1. Neovim opens a `.fol` file
2. Tree-sitter handles syntax/highlighting
3. Neovim launches `fol tool lsp`
4. the server provides semantic editor features

## Proof Goals

`fol/goals` is a server request outside the LSP specification; the server
lists it as `experimental.folGoals` in its capabilities. It takes the usual
text-document position and answers with the goals before the tactic under
the cursor, the same goals `fol tool proof goals` prints:

```text
{
  "theorem": "sample::half_sum_le",
  "status": "open",
  "goals": [
    {
      "hypotheses": [
        { "names": "a, b", "type": "int" },
        { "names": "h", "type": "(0 <= a and a <= b) and b <= 1000000" }
      ],
      "target": "out::holds(sample::half_sum(a, b), fun(r0: int) => r0 <= b)"
    }
  ],
  "goalsBefore": [
    {
      "hypotheses": [
        { "names": "a, b", "type": "int" },
        { "names": "h", "type": "(0 <= a and a <= b) and b <= 1000000" }
      ],
      "target": "out::holds(sample::half_sum(a, b), fun(r0: int) => r0 <= b)"
    }
  ],
  "goalsAfter": [],
  "rendered": "a, b: int\nh: (0 <= a and a <= b) and b <= 1000000\n|- out::holds(sample::half_sum(a, b), fun(r0: int) => r0 <= b)"
}
```

That is the goal before `unf half_sum;` in this package `sample`:

```fol
fun[exp] half_sum(a, b: int): int = {
    return (a + b) / 2;
};

thm half_sum_le(a, b: int): 0 <= a and a <= b and b <= 1000000 -> half_sum(a, b) <= b = prf {
    fix h;
    unf half_sum;
    lia;
};
```

Outside every theorem the result is `null`. The first request after an edit runs
the proof pass of the package, so it belongs on an idle event rather than on every
cursor move. This keeps the goals of the theorem under the cursor in a
scratch window to the right, refreshed on `CursorHold`:

```lua
local goals = { buf = nil, win = nil }

local function show_goals()
  local params = vim.lsp.util.make_position_params(0, "utf-16")
  vim.lsp.buf_request(0, "fol/goals", params, function(err, result)
    if err or result == nil then
      return
    end
    if not (goals.buf and vim.api.nvim_buf_is_valid(goals.buf)) then
      goals.buf = vim.api.nvim_create_buf(false, true)
      vim.bo[goals.buf].filetype = "folgoals"
    end
    local lines = vim.split(result.theorem .. "\n\n" .. result.rendered, "\n")
    vim.api.nvim_buf_set_lines(goals.buf, 0, -1, false, lines)
    if not (goals.win and vim.api.nvim_win_is_valid(goals.win)) then
      goals.win = vim.api.nvim_open_win(goals.buf, false, { split = "right", width = 60 })
    end
  end)
end

vim.api.nvim_create_autocmd("CursorHold", {
  pattern = "*.fol",
  callback = show_goals,
})
```

`updatetime` sets how long the cursor rests before `CursorHold` fires. To
show the goals in a floating window instead, pass the lines to
`vim.lsp.util.open_floating_preview(lines, "text")`.

## Debugging A Setup

Useful checks:

```vim
:echo &filetype
:lua print(vim.inspect(vim.lsp.get_clients({ bufnr = 0 })))
```

And from the shell:

```text
fol tool parse src/main.fol
fol tool lsp
```

If `fol tool lsp` prints nothing and waits, that is correct.

It is a stdio server, not an interactive shell command.

If names from other files or packages do not resolve, check that the file is inside a
directory tree that contains `build.fol` or `fol.work.yaml`.
