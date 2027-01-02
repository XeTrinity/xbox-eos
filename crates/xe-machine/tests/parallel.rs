//! Threads that work on the same memory at the same time.

use xe_cpu::asm::*;
use xe_cpu::{Bus, msr};
use xe_machine::{Machine, Soc, Stage, Stop, THREADS};

const CODE: u64 = 0x1000;
const LOCK: u64 = 0x8000;
const COUNT: u64 = 0x9000;
const EACH: i16 = 20_000;

const LWSYNC: u32 = 0x7C20_04AC;
const PTESYNC: u32 = 0x7C40_04AC;
const PAUSE: u32 = 0x7FFF_FB78;

/// `threads` threads at `prog` with r3 = LOCK, r4 = COUNT and r5 their
/// number.
fn machine(threads: usize, prog: &[u32]) -> Machine {
    let mut soc = Soc::new(vec![], [0; 12]);
    for (i, w) in prog.iter().enumerate() {
        soc.write(CODE + 4 * i as u64, &w.to_be_bytes()).unwrap();
    }
    let mut m = Machine::new(soc);
    m.trace_len = 0;
    m.parallel = true;
    m.stages = vec![(0, Stage::Hypervisor), (0, Stage::Kernel)];
    for (n, c) in m.cpus.iter_mut().enumerate().take(threads) {
        c.running = true;
        c.pc = CODE;
        (c.gpr[3], c.gpr[4], c.gpr[5]) = (LOCK, COUNT, n as u64);
    }
    m
}

/// Run a [`machine`] until r31 of each thread is 1, once with rounds of a fixed
/// length and once in real time, and check both.
fn run(threads: usize, prog: &[u32], check: impl Fn(&Machine)) {
    run_until(threads, prog, |_| false, check);
}

fn run_until(threads: usize, prog: &[u32], enough: impl Fn(&Machine) -> bool, check: impl Fn(&Machine)) {
    for real_time in [false, true] {
        let mut m = machine(threads, prog);
        m.real_time = real_time;
        check(&run_machine(m, threads, &enough));
    }
}

fn run_machine(mut m: Machine, threads: usize, enough: impl Fn(&Machine) -> bool) -> Machine {
    while !enough(&m) && m.cpus[..threads].iter().any(|c| c.gpr[31] != 1) {
        assert!(
            m.icount < 20_000_000_000,
            "stuck: {:?} {:?} {:x?}",
            m.soc.peek_u32(LOCK),
            m.jit.as_ref().map(|j| j.stats.dropped),
            m.cpus.iter().map(|c| c.pc).collect::<Vec<_>>()
        );
        let stop = m.run(1_000_000, &[]);
        assert!(matches!(stop, Stop::Limit), "{stop:?}");
    }
    m
}

#[test]
fn no_reserved_store_gets_lost() {
    let prog = [li(6, EACH), mtctr(6), lwarx(7, 0, 4), addi(7, 7, 1), stwcx_(7, 0, 4), bne(0, -12), bdnz(-16), li(31, 1), b(0)];
    run(THREADS, &prog, |m| assert_eq!(m.soc.peek_u32(COUNT), Some(THREADS as u32 * EACH as u32)));
}

#[test]
fn threads_stop_at_breakpoints_and_nobody_runs_meanwhile() {
    const STOP: u64 = 0xC00;
    let calls = 500;
    // Nothing is at STOP: whoever gets there is served and sent back.
    let prog = [li(6, calls), mtctr(6), ba(STOP as u32), bdnz(-4), li(31, 1), b(0)];
    for real_time in [false, true] {
        let mut m = machine(THREADS, &prog);
        m.real_time = real_time;
        let mut served = [0; THREADS];
        while m.cpus.iter().any(|c| c.gpr[31] != 1) {
            assert!(m.icount < 20_000_000_000, "stuck: {served:?}");
            match m.run(1_000_000, &[0x500, STOP]) {
                Stop::Limit => {}
                Stop::Breakpoint(STOP) => {
                    assert_eq!(m.cpu().pc, STOP);
                    // Loses some if anyone else is at it.
                    let count = m.soc.peek_u32(COUNT).unwrap();
                    m.soc.write(COUNT, &(count + 1).to_be_bytes()).unwrap();
                    served[m.cur] += 1;
                    m.cpu_mut().pc = CODE + 12;
                }
                stop => panic!("{stop:?}"),
            }
        }
        assert_eq!(served, [calls as u32; THREADS]);
        assert_eq!(m.soc.peek_u32(COUNT), Some(THREADS as u32 * calls as u32));
        assert!(m.load.busy.iter().all(|&b| b != 0), "they took turns");
    }
}

#[test]
fn a_spinlock_keeps_others_out() {
    let prog = [
        li(6, EACH),
        mtctr(6),
        li(8, 1),
        // Take the lock.
        lwarx(7, 0, 3),
        cmpwi(0, 7, 0),
        beq(0, 12),
        PAUSE,
        b(-16),
        stwcx_(8, 0, 3),
        bne(0, -24),
        isync(),
        // Two counters that must agree.
        lwz(7, 4, 0),
        addi(7, 7, 1),
        stw(7, 4, 0),
        lwz(7, 4, 0x80),
        addi(7, 7, 1),
        stw(7, 4, 0x80),
        LWSYNC,
        li(7, 0),
        stw(7, 3, 0),
        bdnz(-68),
        li(31, 1),
        b(0),
    ];
    let want = Some(THREADS as u32 * EACH as u32);
    run(THREADS, &prog, |m| assert_eq!((m.soc.peek_u32(COUNT), m.soc.peek_u32(COUNT + 0x80)), (want, want)));
}

#[test]
fn time_is_not_skipped_while_threads_answer_each_other() {
    let prog = [
        // Numbers that cannot be taken for the time.
        lis(12, 0x7000),
        addi(6, 12, EACH),
        cmpwi(0, 5, 0),
        bne(0, 40),
        // One counts at LOCK and waits until the other has counted as far.
        addi(12, 12, 1),
        stw(12, 3, 0),
        PAUSE,
        lwz(7, 4, 0),
        cmpw(0, 7, 12),
        bne(0, -12),
        cmpw(0, 12, 6),
        bne(0, -28),
        b(36),
        // The other copies what it sees.
        PAUSE,
        lwz(7, 3, 0),
        cmpw(0, 7, 12),
        beq(0, -12),
        mr(12, 7),
        stw(12, 4, 0),
        cmpw(0, 12, 6),
        bne(0, -28),
        li(31, 1),
        b(0),
    ];
    run(2, &prog, |m| assert_eq!(m.skipped_ticks, 0));
}

#[test]
fn time_is_skipped_while_everyone_waits_for_it() {
    // 8 << 16 ticks from now, about 10 ms.
    let prog = [mftb(6), addis(6, 6, 8), mftb(7), PAUSE, cmpd(0, 7, 6), blt(0, -12), li(31, 1), PAUSE, b(-4)];
    for real_time in [false, true] {
        let mut m = machine(2, &prog);
        m.real_time = real_time;
        // An hour ahead of the host, so that no time passes by itself.
        m.ticks = 3600 * 50_000_000;
        let m = run_machine(m, 2, |_| false);
        assert!(m.skipped_ticks > 4 << 16, "{}", m.skipped_ticks);
    }
}

#[test]
fn a_program_can_wait_for_the_next_picture_on_the_display() {
    const DISPLAY: u64 = 0x200_EC80_6000;
    // As Direct3D's raster status does it: from the 720th line on, none is shown.
    let prog = [
        lwz(7, 9, 0x530),
        cmpwi(0, 7, 720),
        blt(0, -8),
        lwz(7, 9, 0x530),
        cmpwi(0, 7, 720),
        bc(4, 0, -8),
        lwz(7, 9, 0x530),
        cmpwi(0, 7, 720),
        blt(0, -8),
        li(31, 1),
        b(0),
    ];
    for real_time in [false, true] {
        let mut m = machine(1, &prog);
        m.real_time = real_time;
        m.cpus[0].gpr[9] = 1 << 63 | DISPLAY;
        for (at, v) in [(0x10, 749u32), (0x14, 25 << 16 | 745)] {
            m.soc.write(DISPLAY + at, &v.to_be_bytes()).unwrap();
        }
        let m = run_machine(m, 1, |m| m.soc.gpu.display.frames > 3);
        assert_eq!(m.cpus[0].gpr[31], 1, "it still waits at {:#x}", m.cpus[0].pc);
    }
}

#[test]
fn graphics_commands_see_no_line_from_before_one_that_was_read() {
    const GPU: u64 = 0x200_EC80_0000;
    const RING: u32 = 0x2_0000;
    let prog = [
        li(6, 2000),
        mtctr(6),
        li(10, 0),
        li(8, -1),
        stw(8, 4, 0),
        lwz(7, 9, 0x6530),
        // Have the graphics card store the line too, and wait for that.
        addi(10, 10, 4),
        andi_(10, 10, 127),
        stw(10, 9, 0x714),
        lwz(8, 4, 0),
        cmpwi(0, 8, -1),
        beq(0, -8),
        // It may be from the next picture, but not a little less.
        subf(12, 8, 7),
        cmpwi(0, 12, 0),
        bc(4, 1, 16),
        cmpwi(0, 12, 375),
        bc(4, 0, 8),
        addi(30, 30, 1),
        bdnz(-60),
        li(31, 1),
        b(0),
    ];
    for real_time in [false, true] {
        let mut m = machine(1, &prog);
        m.real_time = real_time;
        m.cpus[0].gpr[9] = 1 << 63 | GPU;
        for (at, v) in [(0x6010, 749u32), (0x6014, 25 << 16 | 745), (0x704, 6), (0x700, RING)] {
            m.soc.write(GPU + at, &v.to_be_bytes()).unwrap();
        }
        // REG_TO_MEM, and a packet that does nothing.
        for (n, v) in [0xC001_3E00, 0x6530 / 4, COUNT as u32 | 2, 0x8000_0000].into_iter().cycle().take(128).enumerate() {
            m.soc.write(RING as u64 + 4 * n as u64, &u32::to_be_bytes(v)).unwrap();
        }
        let m = run_machine(m, 1, |_| false);
        assert_eq!(m.cpus[0].gpr[30], 0, "lines that were over, in real time: {real_time}");
    }
}

#[test]
fn a_clock_is_never_behind_what_another_thread_has_read() {
    let prog = [
        li(6, EACH),
        mtctr(6),
        cmpwi(0, 5, 0),
        bne(0, 28),
        // Thread 0 keeps telling what time it is.
        mftb(7),
        std(7, 4, 0),
        lwz(8, 3, 0),
        cmpwi(0, 8, 1),
        bne(0, -16),
        b(36),
        // Thread 1 compares that with its own clock.
        ld(7, 4, 0),
        LWSYNC,
        mftb(8),
        cmpd(0, 8, 7),
        bc(4, 0, 8),
        addi(30, 30, 1),
        bdnz(-24),
        stw(29, 3, 0),
        li(31, 1),
        b(0),
    ];
    for real_time in [false, true] {
        let mut m = machine(2, &prog);
        m.real_time = real_time;
        m.cpus[1].gpr[29] = 1;
        let m = run_machine(m, 2, |_| false);
        assert_eq!(m.cpus[1].gpr[30], 0, "times that were still to come");
    }
}

#[test]
fn a_thread_interrupts_one_that_is_busy() {
    const IIC: u64 = 1 << 63 | 0x200_0005_0000;
    let turns = 2000;
    let prog = [
        cmpwi(0, 5, 0),
        bne(0, 44),
        // Thread 0 interrupts the other and waits until it has counted that.
        li(12, 0),
        addi(12, 12, 1),
        std(8, 9, 0x10),
        lwz(7, 4, 0),
        cmpw(0, 7, 12),
        bne(0, -8),
        cmpwi(0, 12, turns),
        bne(0, -24),
        li(31, 1),
        b(0),
        // Thread 1 never looks up.
        lwz(7, 4, 0),
        cmpwi(0, 7, turns),
        bne(0, -8),
        li(31, 1),
        b(0),
    ];
    let handler = [ld(20, 9, 0x50), lwz(21, 4, 0), addi(21, 21, 1), stw(21, 4, 0), std(20, 9, 0x60), rfid()];
    for real_time in [false, true] {
        let mut m = machine(2, &prog);
        m.real_time = real_time;
        for (i, w) in handler.iter().enumerate() {
            m.soc.write(0x500 + 4 * i as u64, &w.to_be_bytes()).unwrap();
        }
        // The decrementer interrupts as well.
        m.soc.write(0x900, &rfid().to_be_bytes()).unwrap();
        for (n, c) in m.cpus.iter_mut().enumerate().take(2) {
            c.gpr[9] = IIC + 0x1000 * n as u64;
            // To thread 1, with priority 0x20.
            c.gpr[8] = 1 << 17 | 0x20;
        }
        m.cpus[1].msr |= msr::EE;
        m.soc.iic.threads[1].task_pri = 0;
        let m = run_machine(m, 2, |_| false);
        assert_eq!(m.soc.peek_u32(COUNT), Some(turns as u32));
    }
}

#[test]
fn sync_orders_a_load_after_a_store() {
    orders_a_load_after_a_store(sync());
}

#[test]
fn ptesync_orders_a_load_after_a_store() {
    orders_a_load_after_a_store(PTESYNC);
}

fn orders_a_load_after_a_store(fence: u32) {
    // Each of two threads stores to its own word and reads the other's. At
    // least one must see the other's store. They meet before every turn.
    let meet = |at: i16| {
        [
            // My turn number to LOCK + at + 0x100 * me, then wait for the
            // other's.
            addi(9, 10, at),
            stwx(12, 9, 3),
            fence,
            addi(9, 11, at),
            lwzx(7, 9, 3),
            cmpw(0, 7, 12),
            blt(0, -8),
        ]
    };
    let mut prog = vec![
        li(6, EACH),
        mtctr(6),
        li(12, 0),
        slwi(10, 5, 8),
        xori(11, 10, 0x100),
        // Loop.
        addi(12, 12, 1),
        li(7, 0),
        stwx(7, 10, 4),
    ];
    let top = prog.len() as i32 - 3;
    prog.extend(meet(0));
    prog.extend([li(8, 1), stwx(8, 10, 4), fence, lwzx(13, 11, 4)]);
    // Leave what was seen for the other, meet, and count turns where
    // neither saw anything.
    prog.extend([addi(9, 10, 0x40), stwx(13, 9, 4)]);
    prog.extend(meet(0x40));
    prog.extend([addi(9, 11, 0x40), lwzx(7, 9, 4), add(7, 7, 13), cmpwi(0, 7, 0), bne(0, 8), addi(14, 14, 1)]);
    prog.extend(meet(0x80));
    prog.push(bdnz((top - prog.len() as i32) as i16 * 4));
    prog.extend([li(31, 1), b(0)]);
    run(2, &prog, |m| assert_eq!((m.cpus[0].gpr[14], m.cpus[1].gpr[14]), (0, 0)));
}

#[test]
fn others_call_new_code_once_it_is_announced() {
    const FUNCTION: i16 = 0x3000;
    // Thread 0 patches `li r7, n` into the function, flushes it and
    // announces n; the others wait for n, call and compare. Each reports
    // back before the next one.
    let turns = 20_000;
    let icbi = |ra, rb| x(31, 0, ra, rb, 982, false);
    let dcbst = |ra, rb| x(31, 0, ra, rb, 54, false);
    let mut prog = vec![
        li(20, FUNCTION),
        mtctr(20),
        li(12, 0),
        addis(13, 0, 0x38E0u16 as i16),
        slwi(10, 5, 7),
        cmpwi(1, 5, 0),
        // Loop.
        addi(12, 12, 1),
        cmpwi(0, 12, turns),
    ];
    let top = prog.len() as i32 - 2;
    let end = prog.len();
    prog.push(0);
    let other = prog.len();
    prog.push(0);
    // Thread 0.
    prog.extend([or(8, 13, 12), stw(8, 20, 0), dcbst(0, 20), sync(), icbi(0, 20), sync(), isync(), stw(12, 3, 0)]);
    for n in 1..THREADS as i16 {
        prog.extend([lwz(7, 4, 0x80 * n), cmpw(0, 7, 12), blt(0, -8)]);
    }
    prog.push(b((top - prog.len() as i32) * 4));
    prog[other] = bne(1, 4 * (prog.len() - other) as i16);
    // The others.
    prog.extend([
        lwz(7, 3, 0),
        cmpw(0, 7, 12),
        blt(0, -8),
        isync(),
        // Often enough for it to be compiled again before the next patch.
        li(15, 2000),
        bcctr(20, 0, true),
        cmpw(0, 7, 12),
        beq(0, 8),
        addi(14, 14, 1),
        addic_(15, 15, -1),
        bne(0, -20),
        stwx(12, 10, 4),
    ]);
    prog.push(b((top - prog.len() as i32) * 4));
    prog[end] = bgt(0, 4 * (prog.len() - end) as i16);
    prog.extend([li(31, 1), b(0)]);
    prog.resize((FUNCTION as usize - CODE as usize) / 4, 0);
    prog.extend([li(7, 0), blr()]);
    // How often it gets compiled between two patches is up to the host.
    let replaced = |m: &Machine| m.jit.as_ref().is_some_and(|j| j.stats.dropped > 50);
    let enough = |m: &Machine| replaced(m) && m.soc.peek_u32(LOCK) >= Some(800);
    run_until(THREADS, &prog, enough, |m| {
        assert!(m.cpus.iter().all(|c| c.gpr[14] == 0), "called old code");
        assert!(replaced(m), "the function was hardly ever compiled");
    });
}

#[test]
fn a_flush_reaches_the_other_thread_before_what_follows_it() {
    // Two pages that read as 1 through the TLB and as 0 without. Each thread
    // maps the page the other one flushes; once they have met after that,
    // neither may still see its 1.
    let tlbiel = |rb| x(31, 0, 0, rb, 274, false);
    // One that waits without a pause does not look up until its part of the
    // round is over.
    for pause in [PAUSE, nop()] {
        let meet =
            |at: i16| [addi(9, 16, at), stwx(12, 9, 3), sync(), addi(9, 17, at), pause, lwzx(7, 9, 3), cmpw(0, 7, 12), blt(0, -12), LWSYNC];
        let turns = 3000;
        let mut prog = vec![
            li(6, turns),
            mtctr(6),
            li(12, 0),
            slwi(16, 5, 8),
            xori(17, 16, 0x100),
            // The page to flush, the one to read, and its TLB entry.
            lis(18, 2),
            slwi(10, 5, 12),
            xori(11, 10, 0x1000),
            add(19, 18, 11),
            add(18, 18, 10),
            lis(21, 3),
            add(21, 21, 11),
            srwi(22, 11, 8),
            addi(22, 22, 0x200),
            li(23, 1),
            stw(23, 21, 0),
            // Loop.
            addi(12, 12, 1),
            mtspr(949, 21),
            mtspr(947, 22),
            mtspr(948, 23),
            lwz(7, 19, 0),
            add(15, 15, 7),
        ];
        let top = prog.len() as i32 - 6;
        prog.extend(meet(0));
        prog.extend([tlbiel(18), sync()]);
        prog.extend(meet(0x40));
        prog.extend([lwz(7, 19, 0), add(14, 14, 7)]);
        prog.push(bdnz((top - prog.len() as i32) as i16 * 4));
        prog.extend([li(31, 1), b(0)]);
        run(2, &prog, |m| {
            for c in &m.cpus[..2] {
                assert_eq!((c.gpr[15], c.gpr[14]), (turns as u64, 0));
            }
        });
    }
}

/// The count after two threads have added 1 to it. The second does so in a
/// parallel round while the first has a reservation; then comes `change`.
fn count_after(change: impl Fn(Machine) -> Machine) -> Option<u32> {
    let prog = [
        cmpwi(0, 5, 0),
        bne(0, 44),
        // Thread 0 takes long between its load and its store.
        li(6, 30_000),
        mtctr(6),
        lwarx(7, 0, 4),
        bdnz(0),
        addi(7, 7, 1),
        stwcx_(7, 0, 4),
        bne(0, -24),
        li(31, 1),
        b(0),
        nop(),
        // Thread 1.
        li(6, 1000),
        mtctr(6),
        bdnz(0),
        lwarx(7, 0, 4),
        addi(7, 7, 1),
        stwcx_(7, 0, 4),
        bne(0, -12),
        li(31, 1),
        b(0),
    ];
    let mut m = machine(2, &prog);
    while m.cpus[1].gpr[31] != 1 {
        m.run(500, &[]);
    }
    assert_eq!((m.cpus[0].gpr[31] == 1, m.cpus[0].reservation), (false, Some(COUNT)));
    m = change(m);
    while m.cpus[0].gpr[31] != 1 {
        assert!(m.icount < 10_000_000, "stuck");
        m.run(1000, &[]);
    }
    m.soc.peek_u32(COUNT)
}

#[test]
fn a_reservation_from_a_round_is_good_for_nothing_after_it() {
    let serial = |mut m: Machine| {
        m.parallel = false;
        m
    };
    assert_eq!(count_after(serial), Some(2));
}

#[test]
fn a_damaged_state_is_refused_and_a_failed_save_keeps_the_last_one() {
    let dir = std::env::temp_dir().join(format!("xe-damaged-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("quick.state");
    machine(0, &[]).save_file(&path).unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it");
    let good = std::fs::read(&path).unwrap();
    machine(0, &[]).load_file(&path).unwrap();

    let mut damaged: Vec<Vec<u8>> = [8, good.len() / 3, good.len() / 2, good.len() - 1]
        .map(|at| {
            let mut bytes = good.clone();
            bytes[at] ^= 0xFF;
            bytes
        })
        .into();
    damaged.extend([good[..good.len() - 1].to_vec(), good[..8].to_vec(), Vec::new()]);
    for bytes in damaged {
        std::fs::write(&path, bytes).unwrap();
        assert!(machine(0, &[]).load_file(&path).is_err());
    }

    std::fs::write(&path, &good).unwrap();
    // Nothing can be written where the new one is made.
    std::fs::create_dir(dir.join("quick.state.part")).unwrap();
    assert!(machine(0, &[]).save_file(&path).is_err());
    assert!(std::fs::read(&path).unwrap() == good);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_reservation_does_not_outlive_a_saved_state() {
    let load = |mut m: Machine| {
        let path = std::env::temp_dir().join(format!("xe-reservation-{}", std::process::id()));
        m.save_file(&path).unwrap();
        // Goes on one thread at a time until it has seen the kernel run.
        let mut m = machine(0, &[]);
        m.stages.clear();
        m.load_file(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        m
    };
    assert_eq!(count_after(load), Some(2));
}
