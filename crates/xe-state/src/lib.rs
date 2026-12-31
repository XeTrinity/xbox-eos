//! Save states. Every struct names all of its fields in [`state!`], so
//! adding one without deciding whether it is saved does not compile. The
//! format has no versions: a state is only good for the build layout that
//! wrote it.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::Hash;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub trait State {
    fn save(&self, w: &mut dyn Write) -> Result<()>;
    /// Replace the contents with what [`State::save`] wrote.
    fn load(&mut self, r: &mut dyn Read) -> Result<()>;

    fn save_slice(s: &[Self], w: &mut dyn Write) -> Result<()>
    where
        Self: Sized,
    {
        s.iter().try_for_each(|x| x.save(w))
    }

    fn load_slice(s: &mut [Self], r: &mut dyn Read) -> Result<()>
    where
        Self: Sized,
    {
        s.iter_mut().try_for_each(|x| x.load(r))
    }
}

pub fn bad(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("save state: {what}"))
}

/// Implement [`State`] for a struct. Fields after `skip` keep their
/// current value on load.
#[macro_export]
macro_rules! state {
    ($t:ty { $($f:ident),* $(,)? } $(skip { $($s:ident),* $(,)? })?) => {
        impl $crate::State for $t {
            fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
                let Self { $($f,)* $($($s: _,)*)? } = self;
                $($crate::State::save($f, w)?;)*
                Ok(())
            }
            fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
                let Self { $($f,)* $($($s: _,)*)? } = self;
                $($crate::State::load($f, r)?;)*
                Ok(())
            }
        }
    };
}

/// Implement [`State`] for an enum, which has to name all of its variants and
/// their fields. In the file a variant has its name.
#[macro_export]
macro_rules! state_enum {
    ($t:ty { $($v:ident $(($($p:ident),+))? $({ $($n:ident),+ })?),+ $(,)? }) => {
        impl $crate::State for $t {
            fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
                match self {
                    $(Self::$v $(($($p),+))? $({ $($n),+ })? => {
                        $crate::State::save(&String::from(stringify!($v)), w)?;
                        $($($crate::State::save($p, w)?;)+)?
                        $($($crate::State::save($n, w)?;)+)?
                    })+
                }
                Ok(())
            }
            fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
                let name: String = $crate::read(r)?;
                *self = match name.as_str() {
                    $(stringify!($v) => {
                        $($(let $p = $crate::read(r)?;)+)?
                        $($(let $n = $crate::read(r)?;)+)?
                        Self::$v $(($($p),+))? $({ $($n),+ })?
                    })+
                    _ => return Err($crate::bad("not written by this build")),
                };
                Ok(())
            }
        }
    };
}

macro_rules! ints {
    ($($t:ty)*) => {$(
        impl State for $t {
            fn save(&self, w: &mut dyn Write) -> Result<()> {
                w.write_all(&self.to_le_bytes())
            }
            fn load(&mut self, r: &mut dyn Read) -> Result<()> {
                let mut b = [0; size_of::<$t>()];
                r.read_exact(&mut b)?;
                *self = <$t>::from_le_bytes(b);
                Ok(())
            }
        }
    )*};
}
ints!(u16 u32 u64 u128 i16 i32 i64 f32);

const PAGE: usize = 4096;

impl State for u8 {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        w.write_all(&[*self])
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        r.read_exact(std::slice::from_mut(self))
    }
    // Memory is mostly empty: a flag per page says whether it follows.
    fn save_slice(s: &[u8], w: &mut dyn Write) -> Result<()> {
        for page in s.chunks(PAGE) {
            let used = page.iter().any(|&b| b != 0);
            w.write_all(&[used as u8])?;
            if used {
                w.write_all(page)?;
            }
        }
        Ok(())
    }
    fn load_slice(s: &mut [u8], r: &mut dyn Read) -> Result<()> {
        for page in s.chunks_mut(PAGE) {
            let mut used = false;
            used.load(r)?;
            if used { r.read_exact(page)? } else { page.fill(0) }
        }
        Ok(())
    }
}

impl State for bool {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        (*self as u8).save(w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        let mut b = 0u8;
        b.load(r)?;
        *self = match b {
            0 => false,
            1 => true,
            _ => return Err(bad("not written by this build")),
        };
        Ok(())
    }
}

impl State for AtomicU32 {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        AtomicU32::load(self, Relaxed).save(w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        State::load(self.get_mut(), r)
    }
}

impl State for usize {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        (*self as u64).save(w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        *self = read::<u64>(r)? as usize;
        Ok(())
    }
}

pub fn read<T: State + Default>(r: &mut dyn Read) -> Result<T> {
    let mut v = T::default();
    v.load(r)?;
    Ok(v)
}

fn length(r: &mut dyn Read) -> Result<usize> {
    let n = read::<u64>(r)?;
    if n > 1 << 32 {
        return Err(bad("not written by this build"));
    }
    Ok(n as usize)
}

impl State for String {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.len().save(w)?;
        w.write_all(self.as_bytes())
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        let mut b = vec![0; length(r)?];
        r.read_exact(&mut b)?;
        *self = String::from_utf8(b).map_err(|_| bad("bad text"))?;
        Ok(())
    }
}

impl<T: State, const N: usize> State for [T; N] {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        T::save_slice(self, w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        T::load_slice(self, r)
    }
}

impl<T: State + ?Sized> State for Box<T> {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        (**self).save(w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        (**self).load(r)
    }
}

impl<T: State + Default> State for Vec<T> {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.len().save(w)?;
        T::save_slice(self, w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        let n = length(r)?;
        self.resize_with(n, T::default);
        T::load_slice(self, r)
    }
}

impl<T: State + Default> State for VecDeque<T> {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.len().save(w)?;
        self.iter().try_for_each(|x| x.save(w))
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        *self = (0..length(r)?).map(|_| read(r)).collect::<Result<_>>()?;
        Ok(())
    }
}

impl<T: State + Default> State for Option<T> {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.is_some().save(w)?;
        self.as_ref().map_or(Ok(()), |x| x.save(w))
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        *self = if read::<bool>(r)? { Some(read(r)?) } else { None };
        Ok(())
    }
}

impl<T: State + Default + Ord> State for BTreeSet<T> {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.len().save(w)?;
        self.iter().try_for_each(|x| x.save(w))
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        *self = (0..length(r)?).map(|_| read(r)).collect::<Result<_>>()?;
        Ok(())
    }
}

impl<K: State + Default + Ord, V: State + Default> State for BTreeMap<K, V> {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.len().save(w)?;
        self.iter().try_for_each(|(k, v)| k.save(w).and_then(|_| v.save(w)))
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        *self = (0..length(r)?).map(|_| Ok((read(r)?, read(r)?))).collect::<Result<_>>()?;
        Ok(())
    }
}

/// In order, so that equal ones are equal files.
impl<K: State + Default + Ord + Hash, V: State + Default> State for HashMap<K, V> {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.len().save(w)?;
        self.iter().collect::<BTreeMap<_, _>>().into_iter().try_for_each(|(k, v)| k.save(w).and_then(|_| v.save(w)))
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        *self = (0..length(r)?).map(|_| Ok((read(r)?, read(r)?))).collect::<Result<_>>()?;
        Ok(())
    }
}

macro_rules! tuples {
    ($(($($n:tt $t:ident)+))*) => {$(
        impl<$($t: State),+> State for ($($t,)+) {
            fn save(&self, w: &mut dyn Write) -> Result<()> {
                $(self.$n.save(w)?;)+
                Ok(())
            }
            fn load(&mut self, r: &mut dyn Read) -> Result<()> {
                $(self.$n.load(r)?;)+
                Ok(())
            }
        }
    )*};
}
tuples!((0 A 1 B) (0 A 1 B 2 C));

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq)]
    struct S {
        a: Vec<u8>,
        b: BTreeMap<u32, Option<u16>>,
        c: VecDeque<(u8, u64, String)>,
        d: [u128; 3],
        kept: u8,
    }
    state!(S { a, b, c, d } skip { kept });

    #[test]
    fn everything_but_skipped_fields_comes_back() {
        let mut a = vec![0u8; 3 * PAGE + 5];
        a[PAGE + 1] = 7;
        a[3 * PAGE + 4] = 9;
        let s = S { a, b: [(1, None), (9, Some(3))].into(), c: [(1, 2, "x".into())].into(), d: [1, 2, u128::MAX], kept: 1 };
        let mut file = Vec::new();
        s.save(&mut file).unwrap();
        assert!(file.len() < 3 * PAGE);
        let mut t = S { a: vec![1; 9], kept: 5, ..Default::default() };
        t.load(&mut &file[..]).unwrap();
        assert_eq!(t, S { kept: 5, ..s });
        assert!(t.load(&mut &file[..file.len() - 1]).is_err());
    }

    #[derive(Debug, Default, PartialEq)]
    enum E {
        #[default]
        Plain,
        Tuple(u32, String),
        Named {
            a: u8,
            b: Option<Box<E>>,
        },
    }
    state_enum!(E { Plain, Tuple(a, b), Named { a, b } });

    #[test]
    fn an_enum_comes_back_with_what_is_in_it() {
        let all = [E::Named { a: 3, b: Some(Box::new(E::Tuple(7, "x".into()))) }, E::Plain];
        for e in all {
            let mut file = Vec::new();
            e.save(&mut file).unwrap();
            assert_eq!(read::<E>(&mut &file[..]).unwrap(), e);
        }
        let mut file = Vec::new();
        String::from("Other").save(&mut file).unwrap();
        assert!(read::<E>(&mut &file[..]).is_err());
    }

    #[test]
    fn equal_maps_are_equal_files() {
        let saved = |keys: &mut dyn Iterator<Item = u32>| {
            let map: HashMap<u32, u32> = keys.map(|k| (k, k + 1)).collect();
            let mut file = Vec::new();
            map.save(&mut file).unwrap();
            assert_eq!(read::<HashMap<u32, u32>>(&mut &file[..]).unwrap(), map);
            file
        };
        assert_eq!(saved(&mut (0..100)), saved(&mut (0..100).rev()));
    }
}
