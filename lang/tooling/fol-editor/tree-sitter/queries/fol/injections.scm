((asm_raw_block) @injection.content
  (#offset! @injection.content 0 1 0 -1)
  (#set! injection.language "asm")
  (#set! injection.include-children))

((comment) @injection.content
  (#set! injection.language "comment"))

((doc_comment) @injection.content
  (#match? @injection.content "^`\\[doc\\].+`$")
  (#offset! @injection.content 0 6 0 -1)
  (#set! injection.language "markdown"))
