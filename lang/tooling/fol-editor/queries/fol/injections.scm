((asm_raw_block) @injection.content
  (#set! injection.language "asm"))

((comment) @injection.content
  (#set! injection.language "comment"))

((doc_comment) @injection.content
  (#set! injection.language "markdown"))
