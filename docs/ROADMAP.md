# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for Corona 16MB: EDC, header, keyvault, CB_A/CB_B/CD. CF/CG pending. |
| M1 CPU | Integer, branch, system, load/store PowerPC with tests | Core done (46 tests). FPU arithmetic, VMX/VMX128 pending. |
| M2 Boot harness | Run the console's own CB from reset | CB_A runs fully and hands off to CB_B; CB_B initializing on-die hardware. |
| M3 Hypervisor + kernel | Page tables/MMU, interrupts, SMC, NAND controller, memory encryption/hashing | Not started |
| M4 GPU | Xenos command processor, shader translation via wgpu, first dashboard frame | Not started |
| M5 Speed + games | Recompiler, DVD drive, disc images | Not started |

## Next steps

1. Supply the boot ROM data table CB_B reads (ROM+0xFC points at it): a
   16-byte key at +0x148 and five halfwords at +0x158. See BOOT_LOG.
2. Keep running CB_B: model each on-die block it polls, until it decrypts and
   jumps to CD.
3. CF/CG (patch loaders) decryption in the NAND tool.
4. A real MMU (SLB + hashed page table) before the hypervisor.
