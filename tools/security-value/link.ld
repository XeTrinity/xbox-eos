/* At address 0, where XeLL starts a program the way it starts Linux. */
ENTRY(_start)
PHDRS { all PT_LOAD FLAGS(7); }
SECTIONS
{
  . = 0;
  .all : { KEEP(*(.start)) *(.text*) *(.rodata*) *(.data*) *(.got*) *(.sdata*) *(.sbss*) *(.bss*) } :all
  /DISCARD/ : { *(.eh_frame*) *(.comment) *(.gnu*) *(.note*) }
}
