//! Objects by address, and calls that name them.

use super::Table;
use crate::guest::latin;
use crate::kernel::{Kernel, Out, status};
use crate::objects::{Body, types};

pub(super) const TABLE: Table = &[
    (0x102, "ObCreateObject", |k, a| {
        // (type, attributes, size, out)
        match k.create_object(a[0], a[2], Body::Plain) {
            Some(at) => {
                let named = k.attributes(a[1]);
                k.name_object(at, named);
                k.w32(a[3], at);
                status::SUCCESS.into()
            }
            None => status::NO_MEMORY.into(),
        }
    }),
    (0x108, "ObInsertObject", |k, a| {
        // (object, access, extra references, handle)
        let handle = k.add_handle(a[0]);
        k.release_object(a[0]);
        k.w32_opt(a[3], handle);
        status::SUCCESS.into()
    }),
    (0x105, "ObDereferenceObject", |k, a| {
        k.release_object(a[0]);
        Out::Nothing
    }),
    (0x10F, "ObReferenceObject", |k, a| {
        k.reference(a[0]);
        Out::Nothing
    }),
    (0x107, "ObGetWaitableObject", |k, a| k.waitable(a[0]).into()),
    (0x110, "ObReferenceObjectByHandle", |k, a| match k.object(a[0], (a[1] != 0).then_some(a[1])) {
        Ok(at) => {
            k.reference(at);
            k.w32(a[2], at);
            status::SUCCESS.into()
        }
        Err(e) => {
            k.w32(a[2], 0);
            e.into()
        }
    }),
    (0x111, "ObReferenceObjectByName", |k, a| {
        // (name, flags, type, context, out)
        let name = latin(&k.counted(a[0]));
        by_name(k, &name, a[2]).map(|at| k.w32(a[4], at)).into()
    }),
    (0x10D, "ObOpenObjectByName", |k, a| {
        // (attributes, type, context, out)
        let Some((name, _)) = k.attributes(a[0]) else { return status::INVALID_PARAMETER.into() };
        let found = by_name(k, &name, a[1]);
        let opened = found.map(|at| {
            let handle = k.add_handle(at);
            k.release_object(at);
            k.w32(a[3], handle);
        });
        opened.into()
    }),
    (0x10E, "ObOpenObjectByPointer", |k, a| {
        let handle = k.add_handle(a[0]);
        k.w32(a[1], handle);
        status::SUCCESS.into()
    }),
    (0x103, "ObCreateSymbolicLink", |k, a| {
        let [link, target] = [a[0], a[1]].map(|s| latin(&k.counted(s)));
        k.note(format!("{link} stands for {target}"));
        if k.link(&link, &target) { status::SUCCESS } else { status::OBJECT_NAME_COLLISION }.into()
    }),
    (0x113, "ObTranslateSymbolicLink", |k, a| {
        // (attributes, text {length, room, address}). Without room it gives the
        // start of the path, and never a zero behind it (observed).
        let Some((name, _)) = k.attributes(a[0]) else { return status::INVALID_PARAMETER.into() };
        let text = k.r32(a[0] + 4);
        let below_root = !k.counted(text).starts_with(b"\\");
        let (path, answer) = match k.translate(&name) {
            Ok(path) => (path, status::SUCCESS),
            Err(_) if below_root => (String::new(), status::OBJECT_NAME_NOT_FOUND),
            Err(directory) => (directory.to_owned(), status::OBJECT_NAME_NOT_FOUND),
        };
        let (room, at) = (k.r16(a[1] + 2) as usize, k.r32(a[1] + 4));
        let path = &path.as_bytes()[..path.len().min(room)];
        k.write(at, path);
        k.w16(a[1], path.len() as u16);
        answer.into()
    }),
    (0x104, "ObDeleteSymbolicLink", |k, a| {
        let link = latin(&k.counted(a[0])).to_lowercase();
        match k.names.get(&link).copied() {
            Some(at) => {
                k.release_object(at);
                status::SUCCESS.into()
            }
            None => status::OBJECT_NAME_NOT_FOUND.into(),
        }
    }),
];

/// Find an object by its name and take a reference.
fn by_name(k: &mut Kernel, name: &str, kind: u32) -> Result<u32, u32> {
    let name = name.to_lowercase();
    let at = match k.names.get(&name) {
        Some(&at) => at,
        None => *k.names.get(&k.resolve(&name).to_lowercase()).ok_or(status::OBJECT_NAME_NOT_FOUND)?,
    };
    if kind != 0 && k.objects[&at].kind != kind {
        let link = k.variable(types::LINK);
        let known = k.objects[&at].kind == link;
        return Err(if known { status::OBJECT_NAME_NOT_FOUND } else { status::OBJECT_TYPE_MISMATCH });
    }
    k.reference(at);
    Ok(at)
}
