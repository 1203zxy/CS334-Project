OUTPUT_ARCH(riscv)
ENTRY(_start)

PHDRS {
  code PT_LOAD FILEHDR PHDRS FLAGS(5);
  data PT_LOAD FLAGS(6);
}

SECTIONS {
  . = 0x10000 + SIZEOF_HEADERS;
  .text : { *(.text .text.*) *(.rodata .rodata.*) } :code
  . = ALIGN(4096);
  .data : { *(.data .data.*) *(.bss .bss.*) } :data
  /DISCARD/ : { *(.note*) *(.comment) }
}
