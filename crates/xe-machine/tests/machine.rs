//! Scheduler and shared-time tests: small programs on the whole machine.

use xe_cpu::asm::*;
use xe_cpu::{Bus, irq, spr, tscr};
use xe_machine::{CLOCK_IRQ, Machine, Soc, State, Stop, phys};

const CODE: u64 = 0x1000;

fn machine(prog: &[u32]) -> Machine {
    let mut soc = Soc::new(vec![], [0; 12]);
    for (i, w) in prog.iter().enumerate() {
        soc.write(CODE + 4 * i as u64, &w.to_be_bytes()).unwrap();
    }
    let mut m = Machine::new(soc);
    m.cpus[0].pc = CODE;
    m
}

/// Suspend every thread, thread 0 wakeable by an external interrupt, with
/// the 1 ms clock armed and routed to it.
fn asleep_on_the_clock(m: &mut Machine) {
    for c in m.cpus.iter_mut() {
        c.running = false;
        c.sprs[spr::TSCR as usize] = tscr::WEXT;
    }
    m.soc.write(0x100, &b(0).to_be_bytes()).unwrap();
    m.soc.write(phys::IRQ_ROUTE + 4 * CLOCK_IRQ, &(0x0080_0000u32 | 1 << 8 | 0x74 >> 2).to_le_bytes()).unwrap();
    m.soc.write(phys::CLOCK_CTRL, &1u32.to_le_bytes()).unwrap();
}

#[test]
fn the_clock_wakes_a_machine_that_is_fully_asleep() {
    let mut m = machine(&[]);
    asleep_on_the_clock(&mut m);
    m.soc.iic.threads[0].task_pri = 0;
    assert!(matches!(m.run(10, &[]), Stop::Limit));
    assert!(m.cpus[0].running);
}

#[test]
fn code_reads_the_security_value_as_it_is_written_in_the_keys() {
    let mut m = machine(&[ld(5, 3, 0)]);
    m.soc.security_value = 0x0123_4567_89AB_CDEF;
    m.cpus[0].gpr[3] = phys::SECURITY_VALUE | 1 << 63;
    m.run(1, &[]);
    assert_eq!(m.cpus[0].gpr[5], 0x0123_4567_89AB_CDEF);
}

#[test]
fn invalidating_a_whole_class_reaches_both_threads_of_the_core() {
    // tlbiel r4 with IS = 3: everything in the class, whatever its page.
    let mut m = machine(&[x(31, 0, 0, 4, 274, false)]);
    m.cpus[0].gpr[4] = 0x35 << 12 | 0xC00;
    let entry = |ea, class: u16| xe_cpu::TlbEntry { ea, size: 0x1000, pa: 0x4000, slot: Some(class << 4 | 1) };
    let (hit, other) = (entry(0x3000_0000, 0x35), entry(0x3000_1000, 0x36));
    for c in m.cpus.iter_mut() {
        c.tlb.push(hit);
        c.tlb.push(other);
    }
    m.run(1, &[]);
    assert_eq!(m.cpus[0].tlb.entries(), [other]);
    assert_eq!(m.cpus[1].tlb.entries(), [other]);
    assert_eq!(m.cpus[2].tlb.entries(), [hit, other], "another core has its own TLB");
}

#[test]
fn a_masked_clock_cannot_wake_anything() {
    let mut m = machine(&[]);
    asleep_on_the_clock(&mut m);
    assert!(matches!(m.run(10, &[]), Stop::AllSuspended));
}

#[test]
fn a_console_can_turn_itself_off() {
    use xe_machine::smc::{Power, TX_DATA, TX_STATUS};
    let mut m = machine(&[b(0)]);
    for (at, word) in [(TX_STATUS, 4), (TX_DATA, 0x8201_0000), (TX_DATA, 0), (TX_DATA, 0), (TX_DATA, 0), (TX_STATUS, 0u32)] {
        m.soc.smc.write32(at, word);
    }
    assert!(matches!(m.run(10, &[]), Stop::Limit));
    for _ in 0..2 {
        assert!(matches!(m.run(100_000_000, &[]), Stop::Power(Power::Off)));
    }
}

#[test]
fn breakpoints_do_not_lose_time() {
    let prog = vec![addi(3, 3, 1); 2000];
    let mut whole = machine(&prog);
    whole.run(1000, &[]);
    let mut broken = machine(&prog);
    let at = CODE + 4 * 1000;
    assert!(matches!(broken.run(1500, &[at]), Stop::Breakpoint(a) if a == at));
    assert_eq!(broken.icount, 1000);
    assert_ne!(whole.cpus[0].tb, 0);
    assert_eq!(broken.cpus[0].tb, whole.cpus[0].tb);
}

#[test]
fn a_thread_that_comes_to_breakpoints_gets_as_far_as_the_others() {
    let mut prog = vec![addi(3, 3, 1); 20];
    prog.push(b(-80));
    let mut m = machine(&prog);
    m.cpus[1].running = true;
    m.cpus[1].pc = CODE + 4;
    m.bp_thread = Some(0);
    while m.icount < 100_000 {
        if let Stop::Breakpoint(_) = m.run(100_000 - m.icount, &[CODE + 40]) {
            m.step_thread(0).unwrap();
        }
    }
    let ran = [m.cpus[0].icount, m.cpus[1].icount];
    assert!(ran[0].abs_diff(ran[1]) < 5_000, "{ran:?}");
}

#[test]
fn single_steps_inside_a_reservation() {
    let mut m = machine(&[lwarx(4, 0, 3), addi(4, 4, 1), stwcx_(4, 0, 3), b(0)]);
    m.cpus[1].running = true;
    m.cpus[1].pc = CODE + 12;
    m.cpus[0].gpr[3] = 0x8000;
    for n in 1..=3 {
        m.run(1, &[]);
        assert_eq!(m.icount, n);
    }
    assert_eq!(m.cpus[0].cr_field(0), 2, "the stwcx. still succeeds");
    assert_eq!(m.soc.peek_u32(0x8000), Some(1));
}

#[test]
fn a_reservation_does_not_outrun_the_limit() {
    let mut prog = vec![addi(5, 5, 1); 2047];
    prog.extend([lwarx(4, 0, 3), addi(4, 4, 1), stwcx_(4, 0, 3), b(0)]);
    let mut m = machine(&prog);
    m.cpus[1].running = true;
    m.cpus[1].pc = CODE + 4 * 2050;
    m.cpus[0].gpr[3] = 0x8000;
    m.run(2048, &[]);
    assert_eq!(m.icount, 2048);
    m.run(2, &[]);
    assert_eq!(m.soc.peek_u32(0x8000), Some(1));
}

#[test]
fn a_decrementer_that_already_fired_wakes_a_sleeping_machine() {
    let mut m = machine(&[]);
    for c in m.cpus.iter_mut() {
        c.running = false;
        c.sprs[spr::TSCR as usize] = 0;
    }
    m.cpus[0].sprs[spr::TSCR as usize] = tscr::WDEC0;
    m.soc.write(0x100, &b(0).to_be_bytes()).unwrap();
    m.cpus[0].sprs[spr::DEC as usize] = 0xFFFF_FFF0;
    m.cpus[0].irq = irq::DECREMENTER;
    assert!(matches!(m.run(10, &[]), Stop::Limit));
}

#[test]
fn time_passes_faster_for_the_only_thread_that_runs_while_it_spins() {
    const HINT: u32 = 0x7FFF_FB78;
    let ticks = |wait: u32| {
        let mut m = machine(&[wait, b(-4)]);
        m.cpus.iter_mut().skip(1).for_each(|c| c.running = false);
        m.run(1000, &[]);
        m.ticks
    };
    assert!(ticks(HINT) > 10 * ticks(li(3, 0)));
}

#[test]
fn a_restored_machine_runs_on_identically() {
    // A counter in memory, stopped in the middle of its reservation.
    let prog = [lwarx(4, 0, 3), addi(4, 4, 1), stwcx_(4, 0, 3), b(-12)];
    let start = || {
        let mut m = machine(&prog);
        m.cpus[0].gpr[3] = 0x8000;
        m
    };
    let mut a = start();
    a.run(5002, &[]);
    let mut file = Vec::new();
    a.save(&mut file).unwrap();
    let mut b = start();
    b.load(&mut &file[..]).unwrap();
    for m in [&mut a, &mut b] {
        m.run(3000, &[]);
    }
    let seen = |m: &Machine| (m.icount, m.cpus[0].pc, m.cpus[0].tb, m.cpus[0].gpr, m.soc.peek_u32(0x8000));
    assert_eq!(seen(&a), seen(&b));
    assert!(seen(&a).4 > Some(1900));
}

#[test]
fn code_rewritten_by_another_thread_replaces_what_was_recompiled() {
    const FUNCTION: u64 = 0x3000;
    let mut m = machine(&[bl((FUNCTION - CODE) as i32), b(-4)]);
    m.trace_len = 0;
    for (i, w) in [li(3, 1), blr()].iter().enumerate() {
        m.soc.write(FUNCTION + 4 * i as u64, &w.to_be_bytes()).unwrap();
    }
    while m.jit.as_ref().is_none_or(|j| j.stats.compiled < 2) {
        assert!(matches!(m.run(10_000, &[]), Stop::Limit));
    }
    m.run(10_000, &[]);
    assert_eq!(m.cpus[0].gpr[3], 1);
    m.soc.write(FUNCTION, &li(3, 2).to_be_bytes()).unwrap();
    m.run(1000, &[]);
    assert_eq!(m.cpus[0].gpr[3], 2);
}

#[test]
fn recompiled_code_stops_at_breakpoints() {
    let mut m = machine(&[addi(3, 3, 1), addi(4, 4, 1), addi(5, 5, 1), b(-12)]);
    m.trace_len = 0;
    let compile = |m: &mut Machine, stops: &[u64], at_least: u64| {
        while m.jit.as_ref().is_none_or(|j| (j.stats.compiled as u64) < at_least) {
            if let Stop::Breakpoint(_) = m.run(10_000, stops) {
                m.step_thread(0).unwrap();
            }
        }
        m.jit.as_ref().unwrap().stats.compiled as u64
    };
    let before = compile(&mut m, &[], 1);
    let at = CODE + 8;
    compile(&mut m, &[at], before + 1);
    for _ in 0..100 {
        assert!(matches!(m.run(10_000, &[at]), Stop::Breakpoint(a) if a == at));
        assert_eq!(m.cpus[0].gpr[4], m.cpus[0].gpr[5] + 1);
        let turn = m.cpus[0].gpr[5];
        m.step_thread(0).unwrap();
        assert_eq!(m.cpus[0].gpr[5], turn + 1);
    }
}
