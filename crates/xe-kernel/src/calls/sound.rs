//! Sound: programs hand in what is to be heard in pieces of 256 samples, and
//! are called each time the next one is due.
//!
//! A piece has six channels one after another, front left and right, centre,
//! bass, and back left and right, as numbers from -1 to 1. The Xenia project
//! describes this (`xaudio2_audio_driver.cc`). The sound hardware gets the sum
//! of all programs as stereo.

use std::collections::{BTreeMap, VecDeque};

use xe_machine::{
    audio,
    xma::{self, field},
};

use super::Table;
use crate::after::After;
use crate::kernel::{Kernel, Out, status};
use crate::memory::{PAGE, protect, view_of};
use crate::objects::Body;
use crate::threads::{Start, kind};

/// Samples in a piece, channels, and bytes of a piece in the hardware's ring.
const SAMPLES: usize = 256;
const CHANNELS: usize = 6;
const PIECE: u32 = SAMPLES as u32 * 4;
/// The hardware goes round this many buffers.
const RING: u32 = 32;
/// Pieces that wait in the hardware, so that a late one is not heard.
const AHEAD: u32 = 3;
/// Pieces a program can hand in before they are due.
const MOST_WAITING: usize = 8;
/// The processor that sound is made on (observed).
const CPU: usize = 4;
/// Above all others that take turns (observed).
const PRIORITY: i32 = 18;

/// Registers of the sound hardware, and bits in them. See `xe_machine::audio`.
const LAST: u64 = audio::BASE + 4;
const CONTROL: u64 = audio::BASE + 8;
const RUN: u32 = 1 << 24;
const RESET: u32 = 1 << 25;
const DONE_INTERRUPT: u32 = 1 << 28;
const DONE: u32 = 1 << 3;
const NOTIFY: u32 = 1 << 31;

/// Streams the decoder can have open, and the bytes that describe one.
const CONTEXTS: u32 = 320;
const CONTEXT: u32 = 64;
/// Registers, from the decoder's first one, with a bit for each stream.
const ENABLE: u64 = 0x140;
const DISABLE: u64 = 0x240;
const CLEAR: u64 = 0x280;

/// How much a centre or back channel adds to each side: 3 dB less.
const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Programs that can listen to the sum (observed).
const LISTENERS: usize = 2;
/// What these functions say to arguments that cannot be right.
const INVALID_ARGUMENT: u32 = 0x8007_0057;
/// Bits of the speakers that a program can override, and one that is never
/// kept (observed).
const OVERRIDABLE: u32 = 0x8001_0000;
const NOT_KEPT: u32 = 0x4000_0000;

/// [`SAMPLES`] samples of all channels.
type Piece = Vec<[f32; CHANNELS]>;

#[derive(Default)]
struct Client {
    /// Holds the argument the program wants. Its function gets this address.
    at: u32,
    call: u32,
    waiting: VecDeque<Piece>,
}

xe_state::state!(Client { at, call, waiting });

#[derive(Default)]
pub(crate) struct Sound {
    clients: Vec<Client>,
    /// Programs that listen to the sum of all sound. They are called for every
    /// piece of it: the address of their argument, and the function.
    listeners: Vec<(u32, u32)>,
    /// The piece they are called for.
    heard: Option<Piece>,
    /// Pieces that have been played.
    pieces: u32,
    /// Event that a buffer has been played, which the sound thread waits for,
    /// and how many have been since it filled one.
    played: u32,
    due: u32,
    /// Where the buffers are, and the one that is filled next.
    buffers: u32,
    next: u32,
    /// Volumes that a program has set, by the kind of sound.
    volumes: BTreeMap<u32, f32>,
    /// Ducking lowers one program's sound while another one's plays.
    ducker: Ducker,
    /// The speakers a program thinks there are.
    speakers: u32,
    /// Streams the decoder can have open, by address, and for those that are
    /// whether they are the title's.
    contexts: Vec<(u32, Option<bool>)>,
}

xe_state::state!(Sound { clients, listeners, heard, pieces, played, due, buffers, next, volumes, ducker, speakers, contexts });

struct Ducker {
    on: bool,
    level: f32,
    /// How loud the other sound has to be.
    threshold: f32,
    /// How many seconds the sound takes to go down, to come back, and stays
    /// down in between.
    attack: f32,
    release: f32,
    hold: f32,
}

xe_state::state!(Ducker { on, level, threshold, attack, release, hold });

impl Default for Ducker {
    /// It leaves the sound as it is. The threshold is 50 dB below the loudest
    /// (all observed).
    fn default() -> Self {
        Ducker { on: false, level: 1.0, threshold: 0.003_162_277_6, attack: 0.05, release: 0.25, hold: 0.5 }
    }
}

pub(super) const TABLE: Table = &[
    (0x1F3, "XAudioRegisterRenderDriverClient", |k, a| {
        // ({function, its argument}, out)
        let (call, argument) = (k.r32(a[0]), k.r32(a[0] + 4));
        if k.devices.sound.buffers == 0 && !start(k) {
            return status::NO_MEMORY.into();
        }
        let Some(at) = k.pool(0x10) else { return status::NO_MEMORY.into() };
        k.w32(at, argument);
        k.devices.sound.clients.push(Client { at, call, waiting: VecDeque::new() });
        k.w32(a[1], at);
        status::SUCCESS.into()
    }),
    (0x1F4, "XAudioUnregisterRenderDriverClient", |k, a| {
        k.devices.sound.clients.retain(|c| c.at != a[0]);
        k.free(a[0]);
        status::SUCCESS.into()
    }),
    (0x1F5, "XAudioSubmitRenderDriverFrame", |k, a| {
        let data = k.bytes(a[1], SAMPLES * CHANNELS * 4);
        let sound = &mut k.devices.sound;
        let Some(c) = sound.clients.iter_mut().find(|c| c.at == a[0]) else { return status::INVALID_PARAMETER.into() };
        if c.waiting.len() < MOST_WAITING {
            c.waiting.push_back(piece(&data));
        }
        status::SUCCESS.into()
    }),
    // What the next four do was observed.
    (0x34C, "XAudioGetRenderDriverTic", |k, _| {
        if k.devices.sound.buffers == 0 && !start(k) {
            return Out::Stop("there is no memory for sound".into());
        }
        k.devices.sound.pieces.into()
    }),
    (0x320, "XAudioRegisterRenderDriverMECClient", |k, a| {
        // ({function, its argument}, out)
        let (call, argument) = if a[0] == 0 { (0, 0) } else { (k.r32(a[0]), k.r32(a[0] + 4)) };
        if call == 0 || k.devices.sound.listeners.len() == LISTENERS {
            return INVALID_ARGUMENT.into();
        }
        if k.devices.sound.buffers == 0 && !start(k) {
            return status::NO_MEMORY.into();
        }
        let Some(at) = k.pool(0x10) else { return status::NO_MEMORY.into() };
        k.w32(at, argument);
        k.devices.sound.listeners.push((at, call));
        k.w32_opt(a[1], at);
        status::SUCCESS.into()
    }),
    (0x321, "XAudioUnregisterRenderDriverMECClient", |k, a| {
        if a[0] == 0 {
            return INVALID_ARGUMENT.into();
        }
        let sound = &mut k.devices.sound;
        if let Some(i) = sound.listeners.iter().position(|l| l.0 == a[0]) {
            sound.listeners.remove(i);
            k.free(a[0]);
        }
        status::SUCCESS.into()
    }),
    (0x322, "XAudioCaptureRenderDriverFrame", |k, a| {
        // (what registering gave, out: a piece as programs hand them in). Only
        // for a function that is called for one.
        let known = a[1] != 0 && k.devices.sound.listeners.iter().any(|l| l.0 == a[0]);
        let Some(heard) = k.devices.sound.heard.as_ref().filter(|_| known) else { return INVALID_ARGUMENT.into() };
        let numbers = (0..CHANNELS).flat_map(|channel| heard.iter().map(move |all| all[channel]));
        let data: Vec<u8> = numbers.flat_map(f32::to_be_bytes).collect();
        k.write(a[1], &data);
        status::SUCCESS.into()
    }),
    (0x1F7, "XAudioGetVoiceCategoryVolumeChangeMask", |k, a| {
        k.w32(a[1], 0);
        status::SUCCESS.into()
    }),
    (0x1F8, "XAudioGetVoiceCategoryVolume", |k, a| {
        let volume = k.devices.sound.volumes.get(&a[0]).copied().unwrap_or(1.0);
        k.w32(a[1], volume.to_bits());
        status::SUCCESS.into()
    }),
    (0x1F9, "XAudioSetVoiceCategoryVolume", |k, a| {
        let volume = number(k);
        k.devices.sound.volumes.insert(a[0], volume);
        status::SUCCESS.into()
    }),
    (0x1FF, "XAudioGetSpeakerConfig", |k, a| {
        k.w32(a[0], k.devices.sound.speakers);
        status::SUCCESS.into()
    }),
    (0x200, "XAudioSetSpeakerConfig", |k, a| {
        k.devices.sound.speakers = a[0] & !NOT_KEPT;
        status::SUCCESS.into()
    }),
    (0x276, "XAudioOverrideSpeakerConfig", |k, a| {
        // Returns whether they are like this already.
        let now = &mut k.devices.sound.speakers;
        let same = (*now ^ a[0]) & OVERRIDABLE == 0;
        if !same {
            *now = *now & !OVERRIDABLE | a[0] & !NOT_KEPT;
        }
        same.into()
    }),
    (0x224, "XMACreateContext", |k, a| {
        let titles = !k.me().system;
        let Some(c) = k.devices.sound.contexts.iter_mut().find(|c| c.1.is_none()) else { return status::NO_MEMORY.into() };
        c.1 = Some(titles);
        let at = c.0;
        k.fill(at, CONTEXT, 0);
        k.w32(a[0], at);
        status::SUCCESS.into()
    }),
    (0x226, "XMAReleaseContext", |k, a| {
        if let Some(c) = k.devices.sound.contexts.iter_mut().find(|c| c.0 == a[0]) {
            c.1 = None;
        }
        Out::Nothing
    }),
    (0x225, "XMAInitializeContext", |k, a| {
        // (stream, how it starts: two buffers with their packets, position in
        // the first, out, its blocks, work buffer, parts to decode at a time,
        // channels, rate, then as for XMASetLoopData). The Xenia project
        // describes this and the other calls (`xboxkrnl_audio_xma.cc`).
        let (at, from) = (a[0], a[1]);
        k.fill(at, CONTEXT, 0);
        for i in 0..2 {
            let (data, packets) = (k.r32(from + 8 * i), k.r32(from + 8 * i + 4));
            set_input(k, at, i as usize, data, packets);
        }
        let rest = [(0x10, field::POSITION), (0x18, field::BLOCKS), (0x20, field::AT_A_TIME), (0x28, field::RATE)];
        for (offset, f) in rest {
            let v = k.r32(from + offset);
            set(k, at, f, v);
        }
        for (offset, f) in [(0x14, field::OUTPUT), (0x1C, field::WORK)] {
            let v = physical(k, from + offset);
            set(k, at, f, v);
        }
        let channels = k.r32(from + 0x24);
        set(k, at, field::STEREO, (channels != 0) as u32);
        set_loop(k, at, from + 0x2C);
        control(k, at, CLEAR);
        status::SUCCESS.into()
    }),
    (0x227, "XMAEnableContext", |k, a| {
        control(k, a[0], ENABLE);
        status::SUCCESS.into()
    }),
    (0x228, "XMADisableContext", |k, a| {
        control(k, a[0], DISABLE);
        status::SUCCESS.into()
    }),
    // The decoder is done as soon as it has been started.
    (0x235, "XMABlockWhileInUse", |_, _| status::SUCCESS.into()),
    (0x229, "XMAGetOutputBufferWriteOffset", |k, a| get(k, a[0], field::WRITE).into()),
    (0x22A, "XMASetOutputBufferReadOffset", |k, a| set(k, a[0], field::READ, a[1])),
    (0x22B, "XMAGetOutputBufferReadOffset", |k, a| get(k, a[0], field::READ).into()),
    (0x22C, "XMASetOutputBufferValid", |k, a| set(k, a[0], field::ROOM, 1)),
    (0x22D, "XMAIsOutputBufferValid", |k, a| get(k, a[0], field::ROOM).into()),
    (0x22E, "XMASetInputBuffer0Valid", |k, a| set(k, a[0], field::VALID[0], 1)),
    (0x22F, "XMAIsInputBuffer0Valid", |k, a| get(k, a[0], field::VALID[0]).into()),
    (0x230, "XMASetInputBuffer1Valid", |k, a| set(k, a[0], field::VALID[1], 1)),
    (0x231, "XMAIsInputBuffer1Valid", |k, a| get(k, a[0], field::VALID[1]).into()),
    (0x232, "XMASetInputBuffer0", |k, a| set_input(k, a[0], 0, a[1], a[2])),
    (0x233, "XMASetInputBuffer1", |k, a| set_input(k, a[0], 1, a[1], a[2])),
    (0x234, "XMAGetPacketMetadata", |k, a| get(k, a[0], field::METADATA).into()),
    (0x236, "XMASetLoopData", |k, a| set_loop(k, a[0], a[1])),
    (0x237, "XMASetInputBufferReadOffset", |k, a| set(k, a[0], field::POSITION, a[1])),
    (0x238, "XMAGetInputBufferReadOffset", |k, a| get(k, a[0], field::POSITION).into()),
    (0x34D, "XAudioEnableDucker", |k, a| {
        k.devices.sound.ducker.on = a[0] != 0;
        status::SUCCESS.into()
    }),
    (0x34E, "XAudioSetDuckerLevel", |k, _| {
        k.devices.sound.ducker.level = number(k);
        Out::Nothing
    }),
    (0x34F, "XAudioIsDuckerEnabled", |k, _| k.devices.sound.ducker.on.into()),
    (0x350, "XAudioGetDuckerLevel", |k, _| give_number(k, k.devices.sound.ducker.level)),
    (0x351, "XAudioGetDuckerThreshold", |k, _| give_number(k, k.devices.sound.ducker.threshold)),
    (0x353, "XAudioGetDuckerAttackTime", |k, _| give_number(k, k.devices.sound.ducker.attack)),
    (0x355, "XAudioGetDuckerReleaseTime", |k, _| give_number(k, k.devices.sound.ducker.release)),
    (0x357, "XAudioGetDuckerHoldTime", |k, _| give_number(k, k.devices.sound.ducker.hold)),
    // Any number is kept (observed).
    (0x352, "XAudioSetDuckerThreshold", |k, _| {
        k.devices.sound.ducker.threshold = number(k);
        Out::Nothing
    }),
    (0x354, "XAudioSetDuckerAttackTime", |k, _| {
        k.devices.sound.ducker.attack = number(k);
        Out::Nothing
    }),
    (0x356, "XAudioSetDuckerReleaseTime", |k, _| {
        k.devices.sound.ducker.release = number(k);
        Out::Nothing
    }),
    (0x358, "XAudioSetDuckerHoldTime", |k, _| {
        k.devices.sound.ducker.hold = number(k);
        Out::Nothing
    }),
];

/// Tell the decoder to do something with a stream.
fn control(k: &mut Kernel, at: u32, bank: u64) {
    let Some(i) = k.devices.sound.contexts.iter().position(|c| c.0 == at) else { return };
    k.device_write(xma::BASE + bank + 4 * (i as u64 / 32), 1 << (i % 32));
}

fn get(k: &mut Kernel, at: u32, xma::Field(word, low, width): xma::Field) -> u32 {
    k.r32(at + 4 * word as u32) >> low & (u32::MAX >> (32 - width))
}

fn set(k: &mut Kernel, at: u32, xma::Field(word, low, width): xma::Field, v: u32) -> Out {
    let (at, mask) = (at + 4 * word as u32, u32::MAX >> (32 - width));
    let rest = k.r32(at) & !(mask << low);
    k.w32(at, rest | (v & mask) << low);
    Out::Nothing
}

/// The physical address of what the address at `at` points to.
fn physical(k: &mut Kernel, at: u32) -> u32 {
    let ea = k.r32(at);
    k.memory.translate(ea).filter(|_| ea != 0).map_or(0, |p| p.0 as u32)
}

fn set_input(k: &mut Kernel, at: u32, buffer: usize, data: u32, packets: u32) -> Out {
    let data = k.memory.translate(data).filter(|_| data != 0).map_or(0, |p| p.0 as u32);
    set(k, at, field::INPUT[buffer], data);
    set(k, at, field::PACKETS[buffer], packets)
}

/// {start, end, how often, last part, first part: u8 each}
fn set_loop(k: &mut Kernel, at: u32, from: u32) -> Out {
    let (start, end, rest) = (k.r32(from), k.r32(from + 4), k.r32(from + 8));
    set(k, at, field::LOOP_START, start);
    set(k, at, field::LOOP_END, end);
    set(k, at, field::LOOPS, rest >> 24);
    set(k, at, field::LOOP_LAST_PART, rest >> 16);
    set(k, at, field::LOOP_START_PART, rest >> 8)
}

/// Give the sound decoder memory for its streams, which programs fill in. It is
/// there before the first program (observed with kernel 17559): the sound library
/// in games reads the address from the decoder before it opens a stream.
pub(crate) fn start_decoder(k: &mut Kernel) -> bool {
    const VIEW: u32 = 0xE000_0000;
    if !k.devices.sound.contexts.is_empty() {
        return true;
    }
    let memory = k.memory.allocate_physical(CONTEXTS * CONTEXT, protect::READ_WRITE, 0, u32::MAX, PAGE, true);
    let Some(physical) = memory else { return false };
    k.tidy();
    k.device_write(xma::BASE, physical);
    let at = view_of(physical, VIEW);
    k.devices.sound.contexts = (0..CONTEXTS).map(|i| (at + i * CONTEXT, None)).collect();
    true
}

/// The first argument that is a fraction.
fn number(k: &Kernel) -> f32 {
    f64::from_bits(k.machine.cpu().fpr[1]) as f32
}

/// Results are in the same register.
fn give_number(k: &mut Kernel, value: f32) -> Out {
    k.machine.cpu_mut().fpr[1] = (value as f64).to_bits();
    Out::Nothing
}

/// What a program hands in, which has one channel after the other.
fn piece(data: &[u8]) -> Piece {
    let at = |channel: usize, i: usize| f32::from_be_bytes(*data[(channel * SAMPLES + i) * 4..].first_chunk().unwrap());
    (0..SAMPLES).map(|i| std::array::from_fn(|channel| at(channel, i))).collect()
}

fn stereo(piece: &Piece) -> impl Iterator<Item = [f32; 2]> {
    piece.iter().map(|&[left, right, centre, _, back_left, back_right]| {
        let centre = centre * SIDE;
        [left + centre + back_left * SIDE, right + centre + back_right * SIDE]
    })
}

/// Give the hardware its ring and start the thread that fills it.
fn start(k: &mut Kernel) -> bool {
    let ring = k.data(8 * RING, 0x100);
    let buffers = k.data(PIECE * RING, 0x100);
    k.devices.sound.played = k.data(0x18, 8);
    k.tidy();
    k.dispatcher(k.devices.sound.played, kind::AUTO_EVENT, 0);
    let Some((physical, _)) = k.memory.translate(buffers) else { return false };
    for i in 0..RING {
        k.w32(ring + 8 * i, (physical as u32 + PIECE * i).swap_bytes());
        k.w32(ring + 8 * i + 4, (NOTIFY | PIECE).swap_bytes());
    }
    let Some((ring, _)) = k.memory.translate(ring) else { return false };
    let sound = &mut k.devices.sound;
    (sound.buffers, sound.next) = (buffers, AHEAD);
    k.route(audio::IRQ, CPU, xe_machine::iic::prio::AUDIO);
    k.device_write(CONTROL, RESET);
    k.device_write(audio::BASE, ring as u32);
    k.device_write(LAST, (AHEAD - 1) << 8);
    k.device_write(CONTROL, RUN | DONE_INTERRUPT);

    let kind = k.variable(crate::objects::types::THREAD);
    let Some(at) = k.create_object(kind, crate::threads::THREAD_SIZE, Body::Plain) else { return false };
    let (pc, tls) = (k.sound_thread(), Default::default());
    let started = k.start_thread(at, Start { system: true, suspended: false, stack: 0x1_0000, pc, args: [0; 2], cpu: CPU, tls });
    k.set_priority(at, PRIORITY);
    started
}

/// A buffer has been played.
pub(crate) fn interrupt(k: &mut Kernel) {
    k.device_write(CONTROL, RUN | DONE_INTERRUPT | DONE);
    k.devices.sound.due += 1;
    k.devices.sound.pieces = k.devices.sound.pieces.wrapping_add(1);
    k.signal(k.devices.sound.played, 1);
}

/// Do not ask the title for sound any more, and decode none of its streams.
pub(super) fn forget_title(k: &mut Kernel) {
    for i in 0..k.devices.sound.contexts.len() {
        if let (at, Some(true)) = k.devices.sound.contexts[i] {
            control(k, at, DISABLE);
            k.devices.sound.contexts[i].1 = None;
        }
    }
    let clients = std::mem::take(&mut k.devices.sound.clients);
    k.devices.sound.clients = clients.into_iter().filter(|c| !k.is_titles(c.call)).collect();
    let listeners = std::mem::take(&mut k.devices.sound.listeners);
    k.devices.sound.listeners = listeners.into_iter().filter(|l| !k.is_titles(l.1)).collect();
}

/// What the sound thread does over and over: wait for a buffer to be played,
/// fill it with what programs have handed in, and ask them for more.
pub(crate) fn turn(k: &mut Kernel) {
    let sound = &mut k.devices.sound;
    if sound.due == 0 {
        let played = sound.played;
        k.wait(vec![played], false, false, None);
        return;
    }
    sound.due -= 1;
    let mut sum = vec![[0.0; CHANNELS]; SAMPLES];
    for piece in sound.clients.iter_mut().filter_map(|c| c.waiting.pop_front()) {
        sum.as_flattened_mut().iter_mut().zip(piece.as_flattened()).for_each(|(s, p)| *s += p);
    }
    let i = sound.next;
    sound.next = (i + 1) % RING;
    let at = sound.buffers + PIECE * i;
    let samples = stereo(&sum).flatten().map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
    let bytes: Vec<u8> = samples.flat_map(i16::to_le_bytes).collect();
    sound.heard = Some(sum);
    k.write(at, &bytes);
    k.device_write(LAST, i << 8);
    tell_listeners(k, 0);
}

/// Call the programs that listen, one after the other, from this one on, and
/// then those that make sound.
pub(crate) fn tell_listeners(k: &mut Kernel, i: usize) {
    match k.devices.sound.listeners.get(i) {
        Some(&(at, call)) => k.call(call, &[at], After::TellListeners(i + 1)),
        None => {
            k.devices.sound.heard = None;
            ask_for_sound(k, 0);
        }
    }
}

/// Call the programs that make sound, one after the other, from this one on.
pub(crate) fn ask_for_sound(k: &mut Kernel, i: usize) {
    if let Some(c) = k.devices.sound.clients.get(i) {
        let (call, at) = (c.call, c.at);
        k.call(call, &[at], After::AskForSound(i + 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_channels_become_two() {
        let mut data = vec![0; SAMPLES * CHANNELS * 4];
        let mut set = |channel: usize, i: usize, v: f32| {
            data[(channel * SAMPLES + i) * 4..][..4].copy_from_slice(&v.to_be_bytes());
        };
        set(0, 0, 0.5);
        set(1, 1, -0.25);
        set(2, 2, 1.0);
        set(3, 3, 1.0);
        set(5, 255, 1.0);
        let out: Vec<_> = stereo(&piece(&data)).collect();
        assert_eq!(out[..4], [[0.5, 0.0], [0.0, -0.25], [SIDE, SIDE], [0.0, 0.0]]);
        assert_eq!(out[255], [0.0, SIDE]);
    }
}
