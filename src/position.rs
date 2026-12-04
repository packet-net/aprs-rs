//! Latitude, longitude and symbol: uncompressed (APRS12c ch. 8) and compressed (ch. 9).

use alloc::format;
use alloc::vec::Vec;

use crate::RefusalCode;
use crate::context::Context;
use crate::refusal::Pending;
use crate::{Code, CompressionFix, CompressionOrigin, CompressionSource, CompressionType, EncodeError, Position, Symbol, base91};

/// The compressed course/speed, range or altitude bytes, kept raw: what they mean depends on the
/// symbol (a weather station sends wind in them) and on the type byte.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cs {
    pub(crate) c: u8,
    pub(crate) s: u8,
    pub(crate) t: CompressionType,
}

pub(crate) struct Decoded {
    pub(crate) position: Position,
    pub(crate) symbol: Symbol,
    /// Bytes used.
    pub(crate) len: usize,
    pub(crate) compressed: bool,
    pub(crate) cs: Option<Cs>,
}

/// Whether a position can start with this byte: a latitude digit (uncompressed) or a symbol table
/// identifier (compressed; overlay digits are written as `a`-`j`).
pub(crate) fn can_start(b: u8) -> bool {
    b.is_ascii_digit() || b == b'/' || b == b'\\' || b.is_ascii_uppercase() || (b'a'..=b'j').contains(&b)
}

/// Decodes a position and symbol at the start of `bytes`. Errors go to `ctx`; `None` when there is
/// no usable position.
pub(crate) fn decode(ctx: &mut Context, bytes: &[u8], offset: usize) -> Option<Decoded> {
    match bytes.first() {
        None => {
            ctx.error(Code::Truncated, "the position is missing", Some(offset));
            None
        }
        Some(b) if b.is_ascii_digit() => uncompressed(ctx, bytes, offset),
        Some(&b) if can_start(b) => compressed(ctx, bytes, offset),
        Some(_) => {
            ctx.error(Code::InvalidPosition, "a position starts with a latitude digit or a symbol table identifier", Some(offset));
            None
        }
    }
}

fn uncompressed(ctx: &mut Context, bytes: &[u8], offset: usize) -> Option<Decoded> {
    if bytes.len() < 19 {
        ctx.error(Code::Truncated, "an uncompressed position needs 19 bytes: latitude, table, longitude, symbol", Some(offset));
        return None;
    }
    // Checked in the order the bytes come: latitude, table, longitude, symbol.
    let lat = &bytes[0..8];
    let lon = &bytes[9..18];

    // Ambiguity: trailing digits of the latitude replaced by spaces (APRS12c ch. 6).
    const LAT_DIGITS: [usize; 4] = [6, 5, 3, 2];
    let mut ambiguity = 0u8;
    while (ambiguity as usize) < LAT_DIGITS.len() && lat[LAT_DIGITS[ambiguity as usize]] == b' ' {
        ambiguity += 1;
    }
    let lat_ignored = &LAT_DIGITS[..ambiguity as usize];
    let lat_ok = lat[4] == b'.'
        && lat[0].is_ascii_digit()
        && lat[1].is_ascii_digit()
        && [2, 3, 5, 6].iter().all(|&i| lat[i].is_ascii_digit() || lat_ignored.contains(&i));
    if !lat_ok {
        ctx.error(Code::InvalidLatitude, "the latitude is not DDMM.hh with N or S (APRS12c ch. 6)", Some(offset));
        return None;
    }
    // Some Kenwood reports blank longitude columns that are significant at the
    // latitude's ambiguity level. Use a box wide enough to cover both axes.
    const LON_DIGITS: [usize; 4] = [7, 6, 4, 3];
    let blanked_decimal = lon[5] == b' ' && ambiguity > 0;
    let mut longitude_ambiguity = ambiguity;
    if ambiguity > 0 {
        for (i, &column) in LON_DIGITS.iter().enumerate().skip(usize::from(ambiguity)) {
            if lon[column] == b' ' {
                longitude_ambiguity = (i + 1) as u8;
            }
        }
    }
    let nonstandard_ambiguity = blanked_decimal || longitude_ambiguity > ambiguity;
    ambiguity = longitude_ambiguity;
    let lat_ignored = &LAT_DIGITS[..ambiguity as usize];
    // An ambiguous position is the centre of the area it covers (interpretations.md).
    let half_box = [0.0, 0.05, 0.5, 5.0, 30.0][ambiguity as usize];
    let digit = |b: &[u8], i: usize, ignored: &[usize]| if ignored.contains(&i) || b[i] == b' ' { 0.0 } else { f64::from(b[i] - b'0') };
    let lat_deg = digit(lat, 0, &[]) * 10.0 + digit(lat, 1, &[]);
    let lat_min = digit(lat, 2, lat_ignored) * 10.0
        + digit(lat, 3, lat_ignored)
        + digit(lat, 5, lat_ignored) / 10.0
        + digit(lat, 6, lat_ignored) / 100.0
        + half_box;
    if lat_min >= 60.0 || lat[2] > b'5' {
        ctx.error(Code::InvalidLatitude, "the latitude minutes are 60 or more", Some(offset));
        return None;
    }
    // The digits and the range come before the hemisphere letter (vectors README, Positions).
    let latitude = lat_deg + lat_min / 60.0;
    if latitude > 90.0 {
        ctx.error(Code::InvalidLatitude, "the latitude is beyond 90 degrees", Some(offset));
        return None;
    }
    let north = match lat[7] {
        b'N' => true,
        b'S' => false,
        b'n' | b's' => {
            if !ctx.tolerate(Code::LowercaseHemisphere, "a lower-case latitude hemisphere (UAP 5.9)", Some(offset + 7)) {
                return None;
            }
            lat[7] == b'n'
        }
        _ => {
            ctx.error(Code::InvalidLatitude, "the latitude hemisphere is not N or S", Some(offset + 7));
            return None;
        }
    };

    // The symbol table sits between latitude and longitude.
    let table_ok = matches!(bytes[8], b'/' | b'\\' | b'0'..=b'9' | b'A'..=b'Z');
    if !table_ok {
        ctx.error(Code::InvalidSymbolTable, "the symbol table identifier is not /, \\, 0-9 or A-Z", Some(offset + 8));
        return None;
    }

    // The latitude's ambiguity applies to the longitude: those digits are ignored, whatever they are.
    let lon_ignored = &LON_DIGITS[..ambiguity as usize];
    let lon_ok = (lon[5] == b'.' || blanked_decimal)
        && (0..3).all(|i| lon[i].is_ascii_digit())
        && [3, 4, 6, 7].iter().all(|&i| lon[i].is_ascii_digit() || (lon[i] == b' ' && lon_ignored.contains(&i)));
    if !lon_ok {
        ctx.error(Code::InvalidLongitude, "the longitude is not DDDMM.hh with E or W (APRS12c ch. 6)", Some(offset + 9));
        return None;
    }
    let lon_deg = digit(lon, 0, &[]) * 100.0 + digit(lon, 1, &[]) * 10.0 + digit(lon, 2, &[]);
    let lon_min = digit(lon, 3, lon_ignored) * 10.0
        + digit(lon, 4, lon_ignored)
        + digit(lon, 6, lon_ignored) / 10.0
        + digit(lon, 7, lon_ignored) / 100.0;
    if lon_min >= 60.0 {
        ctx.error(Code::InvalidLongitude, "the longitude minutes are 60 or more", Some(offset + 9));
        return None;
    }
    let longitude = lon_deg + (lon_min + half_box) / 60.0;
    if longitude > 180.0 {
        ctx.error(Code::InvalidLongitude, "the longitude is beyond 180 degrees", Some(offset + 9));
        return None;
    }
    let east = match lon[8] {
        b'E' => true,
        b'W' => false,
        b'e' | b'w' => {
            if !ctx.tolerate(Code::LowercaseHemisphere, "a lower-case longitude hemisphere (UAP 5.9)", Some(offset + 17)) {
                return None;
            }
            lon[8] == b'e'
        }
        _ => {
            ctx.error(Code::InvalidLongitude, "the longitude hemisphere is not E or W", Some(offset + 17));
            return None;
        }
    };

    let symbol = symbol(ctx, bytes[8], bytes[18], offset + 8, offset + 18, false)?;
    if nonstandard_ambiguity
        && !ctx.tolerate(Code::NonstandardLongitudeAmbiguity, "longitude blanks fall outside the latitude ambiguity", Some(offset + 9))
    {
        return None;
    }
    Some(Decoded {
        position: Position {
            latitude: if north { latitude } else { -latitude },
            longitude: if east { longitude } else { -longitude },
            ambiguity,
        },
        symbol,
        len: 19,
        compressed: false,
        cs: None,
    })
}

fn compressed(ctx: &mut Context, bytes: &[u8], offset: usize) -> Option<Decoded> {
    if bytes.len() < 13 {
        ctx.error(Code::Truncated, "a compressed position needs 13 bytes (APRS12c ch. 9)", Some(offset));
        return None;
    }
    let (Some(y), Some(x)) = (base91::decode(&bytes[1..5]), base91::decode(&bytes[5..9])) else {
        ctx.error(Code::InvalidCompressedPosition, "the compressed latitude or longitude is not base-91", Some(offset + 1));
        return None;
    };
    let latitude = 90.0 - f64::from(y) / 380_926.0;
    let longitude = -180.0 + f64::from(x) / 190_463.0;
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        ctx.error(Code::InvalidCompressedPosition, "the compressed position is out of range", Some(offset + 1));
        return None;
    }
    let symbol = symbol(ctx, bytes[0], bytes[9], offset, offset + 9, true)?;

    let (c, s, t) = (bytes[10], bytes[11], bytes[12]);
    let cs = if c == b' ' {
        None
    } else {
        if !base91::is_digit(c) || !base91::is_digit(s) || !base91::is_digit(t) {
            ctx.error(
                Code::InvalidCompressedPosition,
                "the compressed course/speed, range or altitude bytes are not base-91",
                Some(offset + 10),
            );
            return None;
        }
        let bits = t - 33;
        if bits & 0xC0 != 0
            && !ctx.tolerate(
                Code::CompressionTypeReservedBits,
                "the compression type byte sets its unused high bits (APRS12c ch. 9)",
                Some(offset + 12),
            )
        {
            return None;
        }
        Some(Cs { c, s, t: type_from_bits(bits) })
    };

    Some(Decoded { position: Position { latitude, longitude, ambiguity: 0 }, symbol, len: 13, compressed: true, cs })
}

fn type_from_bits(bits: u8) -> CompressionType {
    CompressionType {
        fix: if bits & 0x20 != 0 { CompressionFix::Current } else { CompressionFix::Old },
        source: match (bits >> 3) & 3 {
            0 => CompressionSource::Other,
            1 => CompressionSource::Gll,
            2 => CompressionSource::Gga,
            _ => CompressionSource::Rmc,
        },
        origin: match bits & 7 {
            0 => CompressionOrigin::Compressed,
            1 => CompressionOrigin::TncBeaconText,
            2 => CompressionOrigin::Software,
            3 => CompressionOrigin::Reserved3,
            4 => CompressionOrigin::Kpc3,
            5 => CompressionOrigin::Pico,
            6 => CompressionOrigin::OtherTracker,
            _ => CompressionOrigin::DigipeaterConversion,
        },
    }
}

pub(crate) fn type_to_bits(t: CompressionType) -> u8 {
    let fix = match t.fix {
        CompressionFix::Old => 0,
        CompressionFix::Current => 0x20,
    };
    let source = match t.source {
        CompressionSource::Other => 0,
        CompressionSource::Gll => 1,
        CompressionSource::Gga => 2,
        CompressionSource::Rmc => 3,
    } << 3;
    let origin = match t.origin {
        CompressionOrigin::Compressed => 0,
        CompressionOrigin::TncBeaconText => 1,
        CompressionOrigin::Software => 2,
        CompressionOrigin::Reserved3 => 3,
        CompressionOrigin::Kpc3 => 4,
        CompressionOrigin::Pico => 5,
        CompressionOrigin::OtherTracker => 6,
        CompressionOrigin::DigipeaterConversion => 7,
    };
    fix | source | origin
}

/// A symbol from its table and code bytes.
pub(crate) fn symbol(ctx: &mut Context, table: u8, code: u8, table_offset: usize, code_offset: usize, compressed: bool) -> Option<Symbol> {
    let table = match table {
        b'/' | b'\\' | b'A'..=b'Z' => table,
        b'0'..=b'9' if !compressed => table,
        b'a'..=b'j' if compressed => b'0' + (table - b'a'),
        _ => {
            ctx.error(Code::InvalidSymbolTable, "the symbol table identifier is not /, \\, 0-9 or A-Z", Some(table_offset));
            return None;
        }
    };
    if !(b'!'..=b'~').contains(&code) {
        ctx.error(Code::InvalidSymbolCode, "the symbol code is not printable ASCII", Some(code_offset));
        return None;
    }
    Some(Symbol { table: table as char, code: code as char })
}

pub(crate) fn check_symbol(symbol: Symbol) -> Result<(), EncodeError> {
    let table_ok = matches!(symbol.table, '/' | '\\' | '0'..='9' | 'A'..='Z');
    if !table_ok {
        return Err(EncodeError::new(RefusalCode::InvalidSymbol, format!("symbol table '{}' is not /, \\, 0-9 or A-Z", symbol.table)));
    }
    if !('!'..='~').contains(&symbol.code) {
        return Err(EncodeError::new(RefusalCode::InvalidSymbol, "the symbol code is not printable ASCII"));
    }
    Ok(())
}

/// Writes an uncompressed position with its symbol. For a `!DAO!`, the result holds the extra
/// latitude and longitude digits (thousandths, or base-91 when `base91`). What is wrong is noted
/// in `p`, and what is written then is thrown away.
pub(crate) fn encode_uncompressed(
    out: &mut Vec<u8>,
    position: &Position,
    symbol: Symbol,
    dao: Option<bool>,
    p: &mut Pending,
) -> Option<(u8, u8)> {
    p.run(check_symbol(symbol));
    let position = checked_position(position, p);
    if position.ambiguity > 0 && dao.is_some() {
        p.note(EncodeError::new(RefusalCode::FieldNotAllowed, "a !DAO! adds precision to an ambiguous position, which contradicts it"));
    }
    if (1..=4).contains(&position.ambiguity) {
        // A position at 90 degrees latitude or 180 degrees longitude has a box centred past it,
        // which no form holds: a decoder reports the centre.
        let half = [1u64, 10, 100, 1000, 6000][usize::from(position.ambiguity)] / 2;
        if cut_to_box(position.latitude, position.ambiguity) + half > 90 * 6000
            || cut_to_box(position.longitude, position.ambiguity) + half > 180 * 6000
        {
            p.note(EncodeError::new(
                RefusalCode::ValueHasNoForm,
                "an ambiguous position at 90 degrees latitude or 180 degrees longitude has a box centred past it",
            ));
        }
    }
    let (lat_text, lat_extra) = coordinate(position.latitude, 2, position.ambiguity, dao);
    let (lon_text, lon_extra) = coordinate(position.longitude, 3, position.ambiguity, dao);
    out.extend_from_slice(&lat_text);
    out.push(if position.latitude.is_sign_negative() { b'S' } else { b'N' });
    out.push(symbol.table as u8);
    out.extend_from_slice(&lon_text);
    out.push(if position.longitude.is_sign_negative() { b'W' } else { b'E' });
    out.push(symbol.code as u8);
    dao.map(|_| (lat_extra, lon_extra))
}

/// The position if it is one that can be written, else a harmless one, with what is wrong noted.
fn checked_position(position: &Position, p: &mut Pending) -> Position {
    let mut fine = true;
    for (value, limit, what) in [
        (position.latitude, 90.0, "latitude must be -90 to 90 degrees"),
        (position.longitude, 180.0, "longitude must be -180 to 180 degrees"),
    ] {
        if !(-limit..=limit).contains(&value) {
            p.note(EncodeError::new(RefusalCode::for_value(value), what));
            fine = false;
        }
    }
    if position.ambiguity > 4 {
        p.note(EncodeError::new(RefusalCode::ValueOutOfRange, "position ambiguity is 0-4 digits"));
        fine = false;
    }
    if fine { *position } else { Position { latitude: 0.0, longitude: 0.0, ambiguity: 0 } }
}

/// The `!DAO!` digits for a position: latitude, then longitude, each the digit (`base91`: the
/// base-91 value, 0-90) a DAO of that precision gives the position written uncompressed. A
/// decoder does not apply them to a compressed position, so there they are written to agree with
/// it: a reader that did apply them lands on the position reported.
pub(crate) fn dao_digits(position: &Position, base91: bool) -> (u8, u8) {
    (coordinate(position.latitude, 2, 0, Some(base91)).1, coordinate(position.longitude, 3, 0, Some(base91)).1)
}

/// A position's hundredths of a minute cut to the start of its ambiguity box (1-4 digits
/// blanked). A value within 1e-6 of a box's edge below it, in boxes, is on the edge.
pub(crate) fn cut_to_box(degrees: f64, ambiguity: u8) -> u64 {
    let size = [1.0, 10.0, 100.0, 1000.0, 6000.0][usize::from(ambiguity)];
    let boxes = degrees.abs() * 6000.0 / size;
    (libm::floor(boxes + 1e-6) * size) as u64
}

/// Degrees and minutes to hundredths (`DDMM.hh` or `DDDMM.hh`), with ambiguity blanks, plus the
/// `!DAO!` digit for the next place when asked for (`Some(base91)`).
fn coordinate(value: f64, degree_digits: usize, ambiguity: u8, dao: Option<bool>) -> (Vec<u8>, u8) {
    let value = value.abs();
    // The value in units of the smallest step written.
    let (per_minute, extra_base) = match dao {
        None => (100.0, 1u64),
        Some(false) => (1000.0, 10),
        Some(true) => (9100.0, 91),
    };
    // Rounding then blanking keeps the box the position is in, and a decoded position (the centre of
    // its box) writes back the same digits.
    let (units, extra) = if ambiguity > 0 && dao.is_none() {
        // An ambiguous position is cut to its box, not rounded and then cut again: a value within a
        // rounding step of 90 or 180 degrees is in the box below the edge (vectors
        // interpretations.md, the ambiguity box).
        (cut_to_box(value, ambiguity), 0)
    } else {
        let units = crate::steps::round(value * 60.0 * per_minute) as u64;
        (units / extra_base, (units % extra_base) as u8)
    };
    // units is now hundredths of a minute.
    let degrees = units / 6000;
    let hundredths = units % 6000;
    let mut text = Vec::with_capacity(9);
    let deg_text = format!("{:0width$}", degrees, width = degree_digits);
    text.extend_from_slice(deg_text.as_bytes());
    text.extend_from_slice(format!("{:02}.{:02}", hundredths / 100, hundredths % 100).as_bytes());
    // Blank the trailing digits: hundredths, tenths, units of minutes, tens of minutes.
    let n = text.len();
    let blanks = [n - 1, n - 2, n - 4, n - 5];
    for &i in &blanks[..ambiguity as usize] {
        text[i] = b' ';
    }
    (text, extra)
}

/// Writes a compressed position: table, latitude, longitude, symbol code. The cs and type bytes follow separately.
pub(crate) fn encode_compressed(out: &mut Vec<u8>, position: &Position, symbol: Symbol, p: &mut Pending) {
    p.run(check_symbol(symbol));
    if position.ambiguity != 0 {
        p.note(EncodeError::new(RefusalCode::FieldNotAllowed, "a compressed position cannot be ambiguous"));
    }
    let mut position = *position;
    if !(-90.0..=90.0).contains(&position.latitude) || !(-180.0..=180.0).contains(&position.longitude) {
        for (value, limit) in [(position.latitude, 90.0), (position.longitude, 180.0)] {
            if !(-limit..=limit).contains(&value) {
                p.note(EncodeError::new(RefusalCode::for_value(value), "the position is out of range"));
            }
        }
        position = Position { latitude: 0.0, longitude: 0.0, ambiguity: 0 };
    }
    let (y, x) = compressed_steps(&position);
    out.push(match symbol.table {
        d @ '0'..='9' => b'a' + (d as u8 - b'0'),
        t => t as u8,
    });
    base91::encode(y, 4, out);
    base91::encode(x, 4, out);
    out.push(symbol.code as u8);
}

/// The compressed latitude and longitude steps for a position.
fn compressed_steps(position: &Position) -> (u32, u32) {
    // Round, rather than truncate as APRS12c's worked example does (interpretations.md).
    let y = crate::steps::round(380_926.0 * (90.0 - position.latitude)) as u32;
    let x = crate::steps::round(190_463.0 * (180.0 + position.longitude)) as u32;
    (y.min(91u32.pow(4) - 1), x.min(91u32.pow(4) - 1))
}

/// The position a compressed report of `position` reads back as, which its `!DAO!` digits follow.
pub(crate) fn compressed_reported(position: &Position) -> Position {
    let (y, x) = compressed_steps(position);
    Position { latitude: 90.0 - f64::from(y) / 380_926.0, longitude: -180.0 + f64::from(x) / 190_463.0, ambiguity: 0 }
}
