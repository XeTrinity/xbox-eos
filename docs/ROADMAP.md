# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for Corona 16MB, except CF/CG in the tool (CD decrypts them in the emulator). |
| M1 CPU | PowerPC, FPU, VMX/VMX128 | Done as an interpreter. Missing: the two Direct3D pack/unpack instructions, FPU rounding modes other than nearest. |
| M2 Boot harness | Run the console's own bootloaders from reset | Done: CB_A, CB_B, CD, hypervisor. |
| M3 Kernel | MMU, interrupts, threads, devices | Six threads, interrupt controller, clock, SMC, flash, PCI, USB (nothing attached), Ethernet PHY. Missing: SATA, audio. |
| M4 GPU | Command processor, shaders, EDRAM, display | Command processor done. Drawing is next. |
| M5 Dashboard | Kernel starts the dashboard and it is visible | Needs M4 and the storage that holds dash.xex. |
| M6 Speed + games | Recompiler, DVD drive, disc images | Not started. |

## Next steps

1. EDRAM, shader execution, rasterizing and resolves, enough to pass the
   kernel's EDRAM test (`0x800C_CC00` in kernel 17502).
2. Display controller: scan-out, vertical blank interrupt, a screen in the
   viewer.
3. SATA, once the kernel looks for its drives.
4. A block recompiler. The interpreter runs about 65 MIPS.
