/* XeLL before 2020 copies each section to its address, but stops without a
   word at one that lies wholly below its own page table, near address 0. */
ENTRY(_start)
PHDRS { all PT_LOAD FLAGS(7); }
SECTIONS
{
  . = 0x100000;
  .all : { KEEP(*(.start)) *(.text*) *(.rodata*) *(.data*) *(.got*) *(.sdata*) *(.sbss*) *(.bss*) } :all
  /DISCARD/ : { *(.eh_frame*) *(.comment) *(.gnu*) *(.note*) }
}
