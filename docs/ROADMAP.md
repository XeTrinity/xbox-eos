# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for Corona 16MB, except CF/CG in the tool (CD decrypts them in the emulator). |
| M1 CPU | PowerPC, FPU, VMX/VMX128 | Done as an interpreter. Missing: FPU rounding modes other than nearest. |
| M2 Boot harness | Run the console's own bootloaders from reset | Done: CB_A, CB_B, CD, hypervisor. |
| M3 Kernel | MMU, interrupts, threads, devices | Six threads, interrupt controller, clock, SMC, flash, PCI, USB (nothing attached), Ethernet PHY, analog audio with the XMA decoder. Missing: SATA, digital audio. |
| M4 GPU | Command processor, shaders, EDRAM, display | Draws, resolves and scan-out work in software. Missing: anisotropic filtering, shader memory export, gamma ramp on scan-out. |
| M5 Dashboard | Kernel starts the dashboard and it is visible | The boot animation shows. Next is what the kernel waits for after it. |
| M6 Speed + games | Recompiler, DVD drive, disc images | Not started. |

## Next steps

1. Follow the boot past the animation to XAM and dash.xex.
2. The console's screen in the viewer.
3. SATA, once the kernel looks for its drives.
4. Speed: rendering dominates once the animation starts, then the
   interpreter (about 65 MIPS); a block recompiler is the fix for that.
