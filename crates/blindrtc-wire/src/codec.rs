//! The TLS presentation language as MLS writes it (RFC 9420 §2.1): numbers
//! big-endian, and before anything of variable length its length in bytes, in
//! one, two or four bytes.

pub trait Wire: Sized {
    fn write(&self, out: &mut Vec<u8>);

    /// Takes a value from the front of `input`. None if there is none.
    fn read(input: &mut &[u8]) -> Option<Self>;

    #[doc(hidden)]
    fn write_all(list: &[Self], out: &mut Vec<u8>) {
        for value in list {
            value.write(out);
        }
    }

    /// Values until nothing is left. Each takes at least one byte.
    #[doc(hidden)]
    fn read_all(mut input: &[u8]) -> Option<Vec<Self>> {
        let mut list = Vec::new();
        while !input.is_empty() {
            list.push(Self::read(&mut input)?);
        }
        Some(list)
    }
}

pub fn encode(message: &impl Wire) -> Vec<u8> {
    let mut out = Vec::new();
    message.write(&mut out);
    out
}

/// Bytes after the message are ignored (SPEC.md §1.2, principle 5).
pub fn decode<T: Wire>(mut bytes: &[u8]) -> Option<T> {
    T::read(&mut bytes)
}

fn take<'a>(input: &mut &'a [u8], length: usize) -> Option<&'a [u8]> {
    let (taken, rest) = input.split_at_checked(length)?;
    *input = rest;
    Some(taken)
}

fn write_length(length: usize, out: &mut Vec<u8>) {
    match length {
        0..0x40 => out.push(length as u8),
        0x40..0x4000 => out.extend((0x4000 | length as u16).to_be_bytes()),
        0x4000..0x4000_0000 => out.extend((0x8000_0000 | length as u32).to_be_bytes()),
        _ => panic!("no message is a gibibyte long"),
    }
}

/// Refuses a length written in more bytes than it needs.
fn read_length(input: &mut &[u8]) -> Option<usize> {
    let (length, least) = match input.first()? >> 6 {
        0 => (usize::from(u8::read(input)?), 0),
        1 => (usize::from(u16::read(input)? & 0x3fff), 0x40),
        2 => ((u32::read(input)? & 0x3fff_ffff) as usize, 0x4000),
        _ => return None,
    };
    (length >= least).then_some(length)
}

impl<const N: usize> Wire for [u8; N] {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend(self);
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        take(input, N)?.try_into().ok()
    }
}

impl Wire for u8 {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        <[u8; 1]>::read(input).map(|[byte]| byte)
    }

    fn write_all(list: &[Self], out: &mut Vec<u8>) {
        out.extend(list);
    }

    fn read_all(input: &[u8]) -> Option<Vec<Self>> {
        Some(input.to_vec())
    }
}

macro_rules! numbers {
    ($($number:ty),*) => {$(
        impl Wire for $number {
            fn write(&self, out: &mut Vec<u8>) {
                self.to_be_bytes().write(out);
            }

            fn read(input: &mut &[u8]) -> Option<Self> {
                Wire::read(input).map(Self::from_be_bytes)
            }
        }
    )*};
}

numbers!(u16, u32, u64);

impl<T: Wire> Wire for Option<T> {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.is_some()));
        if let Some(value) = self {
            value.write(out);
        }
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        match u8::read(input)? {
            0 => Some(None),
            1 => T::read(input).map(Some),
            _ => None,
        }
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) {
        let mut content = Vec::new();
        T::write_all(self, &mut content);
        write_length(content.len(), out);
        out.append(&mut content);
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        let length = read_length(input)?;
        T::read_all(take(input, length)?)
    }
}

impl Wire for String {
    fn write(&self, out: &mut Vec<u8>) {
        write_length(self.len(), out);
        out.extend(self.as_bytes());
    }

    fn read(input: &mut &[u8]) -> Option<Self> {
        String::from_utf8(Wire::read(input)?).ok()
    }
}

/// The fields of a struct, in their order on the wire.
macro_rules! fields {
    ($name:ident: $($field:ident),*) => {
        impl Wire for $name {
            fn write(&self, out: &mut Vec<u8>) {
                $(self.$field.write(out);)*
            }

            fn read(input: &mut &[u8]) -> Option<Self> {
                Some(Self { $($field: Wire::read(input)?),* })
            }
        }
    };
}

/// The type byte of each message, and its fields in their order on the wire.
macro_rules! types {
    ($name:ident: $($byte:literal $variant:ident { $($field:ident),* })*) => {
        impl Wire for $name {
            fn write(&self, out: &mut Vec<u8>) {
                match self {
                    $(Self::$variant { $($field),* } => {
                        out.push($byte);
                        $($field.write(out);)*
                    })*
                }
            }

            fn read(input: &mut &[u8]) -> Option<Self> {
                Some(match u8::read(input)? {
                    $($byte => Self::$variant { $($field: Wire::read(input)?),* },)*
                    _ => return None,
                })
            }
        }
    };
}

pub(crate) use {fields, types};
