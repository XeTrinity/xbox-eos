# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for Corona 16MB: EDC, header, keyvault, CB_A/CB_B/CD. CF/CG decryption in the tool pending (CD does it in the emulator). |
| M1 CPU | Integer, branch, system, load/store PowerPC with tests | Core done (49 tests). FPU arithmetic, VMX/VMX128 pending. |
| M2 Boot harness | Run the console's own bootloaders from reset | Done: CB_A → CB_B → CD → hypervisor on a real dump. |
| M3 Hypervisor + kernel | MMU, interrupts, SMC, threads, devices | Software TLB, SLB, storage interrupts and SMC FIFO done; the kernel runs to POST 0x68. Hardware threads, interrupt controller, timers and storage devices next. |
| M4 GPU | Xenos command processor, shader translation via wgpu, first dashboard frame | Not started |
| M5 Speed + games | Recompiler, DVD drive, disc images | Not started |

## Next steps

1. Bring up the other five hardware threads (CTRL thread-enable, IPIs
   through the interrupt controller at 0x200_0005_xxxx), so the kernel's
   wait at 0x8015_E4F4 can finish.
2. Interrupt controller and decrementer interrupts routed through the
   hypervisor.
3. FPU arithmetic and VMX/VMX128 as the kernel starts using them.
4. Speed: an ERAT-style translation cache and then a block recompiler.
   The interpreter does about 20 MIPS today.
5. CF/CG decryption in the NAND tool.
