//! The 1.0 API: what each decision about names, numbers and refusals promises.

use pdn_aprs::{
    Address, Code, CommentTelemetry, Data, Device, Footprint, MicEReport, Packet, ParseOptions, PathEntry, Phg, Position, PositionReport,
    Positioned, Query, RefusalCode, Severity, Station, Symbol, Telemetry, TelemetryCoefficients, Timestamp, Tone, Weather, WeatherReport,
};

fn me() -> Station {
    Station::new("M0LTE-11").unwrap()
}

fn info(data: Data) -> String {
    String::from_utf8(data.encode().unwrap()).unwrap()
}

#[test]
fn metadata_can_describe_another_station() {
    let line = |packet: Packet| String::from_utf8(packet.to_tnc2().unwrap()).unwrap();
    assert_eq!(line(me().telemetry_names(&["Battery"]).addressee("G3NRW-5").build().unwrap()), "M0LTE-11>APZ001::G3NRW-5  :PARM.Battery");
    assert_eq!(line(me().telemetry_units(&["V"]).addressee("G3NRW-5").build().unwrap()), "M0LTE-11>APZ001::G3NRW-5  :UNIT.V");
    assert_eq!(
        line(me().telemetry_coefficients(&[0.0, 0.5, 0.0]).addressee("G3NRW-5").build().unwrap()),
        "M0LTE-11>APZ001::G3NRW-5  :EQNS.0,0.5,0"
    );
    assert_eq!(
        line(me().telemetry_bits("10101010", "Garden").addressee("G3NRW-5").build().unwrap()),
        "M0LTE-11>APZ001::G3NRW-5  :BITS.10101010,Garden"
    );
    // By default it is the station's own.
    assert_eq!(line(me().telemetry_names(&["Battery"]).build().unwrap()), "M0LTE-11>APZ001::M0LTE-11 :PARM.Battery");
    // The digital bits are text, and refused when they are not eight 0 or 1 characters.
    assert!(me().telemetry_bits("1010", "Garden").build().is_err());
    assert!(me().telemetry(1).bits("2").build().is_err());
}

#[test]
fn a_tone_has_a_kind_and_a_value_as_sent() {
    let base = || me().position(51.45, -0.98).symbol(Symbol::REPEATER).frequency(145.725);
    let tail = |tone: Tone, value: u16| {
        let line = String::from_utf8(base().tone(tone, value).build().unwrap().to_tnc2().unwrap()).unwrap();
        line.split_once("MHz").unwrap().1.to_string()
    };
    assert_eq!(tail(Tone::Tone, 118), " T118");
    assert_eq!(tail(Tone::Ctcss, 100), " C100");
    assert_eq!(tail(Tone::Dcs, 23), " D023");
    assert_eq!(tail(Tone::Off, 0), " Toff");
    // A frequency is rounded to its step, not refused for extra decimals.
    let line =
        String::from_utf8(me().position(51.45, -0.98).symbol(Symbol::REPEATER).frequency(145.7251).build().unwrap().to_tnc2().unwrap())
            .unwrap();
    assert!(line.ends_with("145.725MHz"), "{line}");
}

#[test]
fn mic_e_is_made_by_create_and_never_loses_its_destination() {
    let mic_e = me().mic_e(42.179, -71.1985).symbol(Symbol::CAR).course_degrees(215.0).speed_knots(9.0).to_data().unwrap();
    // The destination passed in is not used; the one the report computes is.
    let packet = Packet::create(Address::new("M0LTE").unwrap(), Address::new("APZ001").unwrap(), Vec::new(), mic_e.clone()).unwrap();
    assert_ne!(packet.destination.as_str(), "APZ001");
    // Encoding the data alone would drop half the position, so it is refused.
    let refused = mic_e.encode().unwrap_err();
    assert!(refused.message().contains("Packet::create"), "{refused}");
}

#[test]
fn a_mic_e_altitude_goes_in_the_bytes_unless_it_came_from_a_slash_a() {
    let decode = |line: &[u8]| Packet::decode_tnc2(line, ParseOptions::LENIENT).unwrap();
    let written = |p: &Packet| {
        let again = Packet::create(p.source.clone(), p.destination.clone(), p.path.clone(), p.data.clone()).unwrap();
        (again.information, again.destination)
    };
    let built = |altitude: &dyn Fn(pdn_aprs::MicEBuilder) -> pdn_aprs::MicEBuilder| {
        altitude(me().mic_e(42.179, -71.1985).symbol(Symbol::CAR)).build()
    };
    // Metres or feet, a builder writes the Mic-E altitude bytes, to the nearest metre: 100 feet is 30 metres,
    // and 1000 feet is 305.
    for altitude in [9176.0, 100.0, 1000.0] {
        let packet = built(&|b| if altitude == 9176.0 { b.altitude_m(altitude) } else { b.altitude_feet(altitude) }).unwrap();
        assert!(!String::from_utf8_lossy(&packet.information).contains("/A="), "{}", String::from_utf8_lossy(&packet.information));
        let heard = decode(&packet.to_tnc2().unwrap());
        let Data::MicE(report) = &heard.data else { panic!("a Mic-E report") };
        assert!(!report.altitude_in_comment);
        assert_eq!(written(&heard), (packet.information.clone(), packet.destination.clone()));
    }
    let (feet_100, metres_30) = (built(&|b| b.altitude_feet(100.0)).unwrap(), built(&|b| b.altitude_m(30.0)).unwrap());
    assert_eq!(feet_100.information, metres_30.information);
    // Outside the Mic-E bytes' range (-10000 to 743570 metres) is refused, not moved to a `/A=`.
    for feet in [-40_000.0, 2_450_000.0] {
        assert_eq!(built(&|b| b.altitude_feet(feet)).unwrap_err().code(), RefusalCode::ValueOutOfRange);
    }
    // An altitude read from a `/A=` is written back as one.
    let line = b"DO1BR-9>UR1QW0:`~\\(\x1c\x1d;(/3\"3r}DO1BR6W&/A=00000070cm";
    let heard = decode(line);
    let Data::MicE(report) = &heard.data else { panic!("a Mic-E report") };
    assert!(report.altitude_in_comment);
    assert!(String::from_utf8_lossy(&written(&heard).0).contains("/A=000000"));
}

#[test]
fn numbers_the_encoder_rounds_are_fractional_and_rounded_once() {
    let position = |fields: Positioned| {
        let fields = Positioned { position: Position { latitude: 51.5, longitude: -0.1, ambiguity: 0 }, symbol: Symbol::CAR, ..fields };
        info(Data::Position(PositionReport { fields, ..PositionReport::default() }))
    };
    assert!(position(Positioned { course_degrees: Some(88.6), speed_knots: Some(1.0), ..Positioned::default() }).ends_with(">089/001"));
    assert!(position(Positioned { course_degrees: Some(88.4), speed_knots: Some(1.0), ..Positioned::default() }).ends_with(">088/001"));
    // The weather's own four.
    let weather = |w: Weather| {
        info(Data::Weather(WeatherReport { timestamp: Some(Timestamp::mdhm(1, 2, 3, 4)), weather: w, comment: String::new() }))
    };
    let w = Weather {
        wind_direction_degrees: Some(89.5),
        wind_speed_mph: Some(1.0),
        wind_gust_mph: Some(2.0),
        temperature_f: Some(70.0),
        humidity_percent: Some(99.7),
        luminosity_w_m2: Some(1412.4),
        ..Weather::default()
    };
    assert_eq!(weather(w.clone()), "_01020304c090s001g002t070h00l412");
    assert!(
        Data::Weather(WeatherReport { weather: Weather { humidity_percent: Some(0.4), ..w }, ..WeatherReport::default() })
            .encode()
            .is_err()
    );
    // A footprint's radius.
    let query =
        |radius: f64| info(Data::Query(Query { query_type: "APRS".into(), footprint: Some(Footprint::new(34.02, -117.15, radius)) }));
    assert_eq!(query(200.4), "?APRS? 34.02,-117.15,0200");
    assert!(Data::Query(Query { query_type: "APRS".into(), footprint: Some(Footprint::new(34.0, 1.0, 10000.0)) }).encode().is_err());
}

#[test]
fn numbers_kept_as_sent_are_written_back_while_they_still_say_the_number() {
    let heard = Packet::decode_tnc2(b"M0LTE>APZ001:T#005,073,190.0,.5,,-0.50,00000000", ParseOptions::LENIENT).unwrap();
    let Data::Telemetry(t) = &heard.data else { panic!("telemetry") };
    assert_eq!(t.analog, [Some(73.0), Some(190.0), Some(0.5), None, Some(-0.5)]);
    assert_eq!(t.analog_text, ["073", "190.0", ".5", "", "-0.50"]);
    assert_eq!(info(heard.data.clone()), "T#005,073,190.0,.5,,-0.50,00000000");
    // Without text the number is written as APRS12c does: three digits for 0-999, else the shortest decimal.
    let numbers = Telemetry {
        sequence: "005".into(),
        analog: vec![Some(5.0), Some(190.0), Some(0.5), None, Some(-94.0)],
        bits: Some("00000000".into()),
        ..Telemetry::default()
    };
    assert_eq!(info(Data::Telemetry(numbers.clone())), "T#005,005,190,0.5,,-94,00000000");
    // Text that no longer says the number is ignored.
    let stale = Telemetry { analog_text: vec!["073".into(), "190.0".into(), "9".into(), String::new(), "-94".into()], ..numbers };
    assert_eq!(info(Data::Telemetry(stale)), "T#005,005,190.0,0.5,,-94,00000000");

    let coefficients = TelemetryCoefficients {
        addressee: "M0LTE".into(),
        coefficients: vec![0.0, 0.53, 1e-7],
        coefficients_text: vec!["0".into(), ".53".into(), "1e-7".into()],
        message_id: None,
    };
    assert_eq!(info(Data::TelemetryCoefficients(coefficients.clone())), ":M0LTE    :EQNS.0,.53,1e-7");
    assert_eq!(
        info(Data::TelemetryCoefficients(TelemetryCoefficients { coefficients_text: Vec::new(), ..coefficients })),
        ":M0LTE    :EQNS.0,0.53,0.0000001"
    );

    let heard = Packet::decode_tnc2(b"M0LTE>APZ001:?APRS? 34.0,-.1715,0200", ParseOptions::LENIENT).unwrap();
    let Data::Query(query) = &heard.data else { panic!("a query") };
    let footprint = query.footprint.as_ref().unwrap();
    assert_eq!((footprint.latitude, footprint.longitude, footprint.radius_miles), (34.0, -0.1715, 200.0));
    assert_eq!(info(heard.data.clone()), "?APRS? 34.0,-.1715,0200");
}

#[test]
fn text_as_sent_must_say_exactly_the_number() {
    let coefficients = |text: &str| TelemetryCoefficients {
        addressee: "M0LTE".into(),
        coefficients: vec![0.1 + 0.2],
        coefficients_text: vec![text.into()],
        message_id: None,
    };
    // 0.1 + 0.2 is not 0.3, so the text does not say it: the number is written.
    assert_eq!(info(Data::TelemetryCoefficients(coefficients("0.3"))), ":M0LTE    :EQNS.0.30000000000000004");
    let telemetry = Telemetry {
        sequence: "001".into(),
        analog: vec![Some(1.0), None, None, None, None],
        analog_text: vec!["1.0000000001".into()],
        bits: Some("00000000".into()),
        ..Telemetry::default()
    };
    assert_eq!(info(Data::Telemetry(telemetry)), "T#001,001,,,,,00000000");
    assert_eq!(Phg { power: 1, height: 61, gain: 0, directivity: 0, beacons_per_hour: None }.height_feet(), 10.0 * 2f64.powi(61));
}

#[test]
fn a_refusal_has_a_reason_to_read() {
    let refused =
        Data::Message(pdn_aprs::Message { addressee: "N0CALL".into(), text: "x".repeat(68), ..Default::default() }).encode().unwrap_err();
    assert!(refused.message().contains("67 characters"));
    assert_eq!(refused.to_string(), refused.message());
    let invalid = Address::new("not an address!").unwrap_err();
    assert_eq!(invalid.text(), "not an address!");
}

#[test]
fn small_things_a_program_reads() {
    assert_eq!(Timestamp::dhm(9, 23, 45).to_string(), "092345z");
    assert_eq!(Timestamp::mdhm(10, 9, 5, 56).to_string(), "10090556");
    assert_eq!(Severity::Warning.to_string(), "warning");
    assert!(Code::ALL.len() >= 64);
    assert_eq!(Code::from_id("invalid-header"), Some(Code::InvalidHeader));
    assert!(Device::DATABASE_VERSION.len() > 8);
    assert!(Device::from_tocall("APRS").is_some());
    assert_eq!(Symbol::CAR.description(), Some("Car"));
    assert_eq!(Symbol::GATEWAY.with_overlay('I').unwrap().description(), Symbol::GATEWAY.description());
    assert_eq!(Symbol::new('/', ' ').description(), None);
    let phg = Phg { power: 5, height: 3, gain: 6, directivity: 2, beacons_per_hour: None };
    assert_eq!((phg.power_watts(), phg.height_feet(), phg.gain_db(), phg.directivity_degrees()), (25, 80.0, 6, Some(90)));
    assert_eq!(Phg { directivity: 0, ..phg }.directivity_degrees(), None);
}

/// Mic-E data a program fills by hand still needs only `Default`.
#[test]
fn hand_built_data_uses_default() {
    let report = MicEReport {
        fields: Positioned {
            position: Position { latitude: 42.179, longitude: -71.1985, ambiguity: 0 },
            symbol: Symbol::CAR,
            ..Positioned::default()
        },
        type_code: Some('`'),
        ..MicEReport::default()
    };
    let packet = Packet::create(Address::new("M0LTE").unwrap(), Address::new("APZ001").unwrap(), Vec::new(), Data::MicE(report)).unwrap();
    assert_eq!(packet.information[0], b'`');
}

#[test]
fn comment_telemetry_is_one_value() {
    let line = String::from_utf8(
        me().position(51.4543, -0.9781)
            .symbol(Symbol::HOUSE)
            .telemetry(CommentTelemetry { sequence: 1, analog: vec![100, 200, 300, 400, 500], digital: Some(5) })
            .build()
            .unwrap()
            .to_tnc2()
            .unwrap(),
    )
    .unwrap();
    assert!(line.contains('|'), "{line}");
}

/// A header TNC2 cannot carry is refused at `create` with `invalid-address`, as the C library
/// refuses it when writing.
#[test]
fn create_refuses_a_header_tnc2_cannot_carry() {
    let line = b"N0CALL>APZ001:}PY2SP_R-R>APRS,TCPIP,G9RXG*:>test";
    let outer = Packet::decode_tnc2(line, ParseOptions::LENIENT).unwrap();
    let Data::ThirdParty(inner) = &outer.data else { panic!("third-party") };
    let refusal = Packet::create(inner.source.clone(), inner.destination.clone(), inner.path.clone(), inner.data.clone()).unwrap_err();
    assert_eq!(refusal.code(), RefusalCode::InvalidAddress);

    // An empty destination (tolerated on reading, UAP 5.2) cannot be written either.
    let empty = Packet::decode_tnc2(b"N0CALL>:>test", ParseOptions::LENIENT).unwrap();
    let refusal = Packet::create(empty.source.clone(), empty.destination.clone(), Vec::new(), empty.data.clone()).unwrap_err();
    assert_eq!(refusal.code(), RefusalCode::InvalidAddress);

    // A bad path entry, likewise.
    let bad = Address::third_party_source("A_B").unwrap();
    let ok = Address::new("N0CALL").unwrap();
    let refusal = Packet::create(ok.clone(), ok.clone(), vec![PathEntry::new(bad)], outer.data.clone()).unwrap_err();
    assert_eq!(refusal.code(), RefusalCode::InvalidAddress);
}

/// Whatever `create` accepts, `to_tnc2` writes a line that reads back with no header error.
#[test]
fn what_create_accepts_reads_back() {
    let texts = ["N0CALL", "N0CALL-15", "A", "PY2SP_R-R", "A B", "", "ABCDEFGHI", "ABCDEFGHIJ", "a-b", "X>Y", "X:Y", "WIDE2-1", "T2SPAIN"];
    let addresses: Vec<Address> =
        texts.iter().flat_map(|t| [Address::new(t), Address::third_party_source(t)]).filter_map(Result::ok).collect();
    let empty = Packet::decode_tnc2(b"N0CALL>:>test", ParseOptions::LENIENT).unwrap().destination;
    let mut all = addresses.clone();
    all.push(empty);
    let data = Packet::decode_tnc2(b"N0CALL>APZ001:>test", ParseOptions::LENIENT).unwrap().data;
    let mut accepted = 0;
    for source in &all {
        for destination in &all {
            for entry in all.iter().map(|a| Some(a.clone())).chain([None]) {
                let path: Vec<PathEntry> = entry.into_iter().map(|a| PathEntry { address: a, used: true }).collect();
                if let Ok(packet) = Packet::create(source.clone(), destination.clone(), path, data.clone()) {
                    accepted += 1;
                    let line = packet.to_tnc2().unwrap();
                    assert!(Packet::decode_tnc2(&line, ParseOptions::LENIENT).is_ok(), "{}", String::from_utf8_lossy(&line));
                    assert!(Packet::decode_tnc2(&line, ParseOptions::STRICT).is_ok(), "{}", String::from_utf8_lossy(&line));
                }
            }
        }
    }
    assert!(accepted > 100);
}

#[test]
fn mic_e_locator_then_telemetry_then_a_spaced_comment_has_its_space() {
    let line = b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G|!:&0'p| DG2MM";
    let strict = Packet::decode_tnc2(line, ParseOptions::STRICT).unwrap();
    assert!(strict.diagnostics.iter().all(|d| d.code != Code::MissingSpaceAfterLocator));
    let Data::MicE(report) = strict.data else { panic!("not Mic-E") };
    assert_eq!(report.locator.as_deref(), Some("IO91"));
    assert_eq!(report.fields.comment, "DG2MM");
}

/// A later Mic-E altitude lifted from between two bars splits them: no telemetry is read, the bars
/// are text straight after the locator, and the locator's space is missing (lenient warns, strict
/// rejects).
#[test]
fn mic_e_telemetry_split_by_a_later_altitude_is_text_after_the_locator() {
    for (line, comment) in [
        (&b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G|!:&0hl!Y[/>\"4e}='p| DG2MM"[..], "|!:&0hl!Y[/>='p| DG2MM"),
        (&b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G|!:&0hl!Y[/>\"4e}='p| hello"[..], "|!:&0hl!Y[/>='p| hello"),
        (&b"N0CALL>S32UVT:`(_fn\"Oj/`IO91SX/G|!:&0hl!Y[/>\"4e}='p| DG2MM"[..], "|!:&0hl!Y[/>='p| DG2MM"),
    ] {
        let lenient = Packet::decode_tnc2(line, ParseOptions::LENIENT).unwrap();
        assert!(lenient.diagnostics.iter().any(|d| d.code == Code::MissingSpaceAfterLocator), "{}", String::from_utf8_lossy(line));
        assert!(lenient.diagnostics.iter().any(|d| d.code == Code::MicEAltitudeNotFirst));
        let Data::MicE(report) = &lenient.data else { panic!("not Mic-E") };
        assert!(report.fields.telemetry.is_none());
        assert_eq!(report.fields.comment, comment);
        let strict = Packet::decode_tnc2(line, ParseOptions::STRICT).unwrap();
        assert!(strict.diagnostics.iter().any(|d| d.code == Code::MissingSpaceAfterLocator && d.severity == Severity::Error));
        assert!(strict.diagnostics.iter().all(|d| d.code != Code::MicEAltitudeNotFirst));
    }
    // Text straight after the locator, with no telemetry, still has no space.
    let line = b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G\"4e}DG2MM";
    assert!(Packet::decode_tnc2(line, ParseOptions::LENIENT).unwrap().diagnostics.iter().any(|d| d.code == Code::MissingSpaceAfterLocator));
}

/// The locator's space is judged on what the decoder's own lifting leaves (vectors interpretations.md,
/// "Where a Mic-E locator is read"). Two spaces after the locator: the first separates it, the comment
/// loses one more, so it is `x`, whatever was lifted in between.
#[test]
fn mic_e_two_spaces_after_the_locator_give_the_comment_x() {
    let comment = |line: &[u8]| {
        let packet = Packet::decode_tnc2(line, ParseOptions::LENIENT).unwrap();
        assert!(packet.diagnostics.iter().all(|d| d.code != Code::MissingSpaceAfterLocator), "{}", String::from_utf8_lossy(line));
        let Data::MicE(report) = packet.data else { panic!("not Mic-E") };
        report.fields.comment
    };
    // A later altitude and telemetry: two variations of each.
    for line in [
        &b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G\"4e}  x"[..],
        &b"N0CALL>S32UVT:`(_fn\"Oj/`IO91SX/G\"4e}  x"[..],
        &b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G|!:&0'p|  x"[..],
        &b"N0CALL>S32UVT:`(_fn\"Oj/`IO91SX/G|!:&0'p|  x"[..],
    ] {
        assert_eq!(comment(line), "x", "{}", String::from_utf8_lossy(line));
    }
    // One space is only the separator.
    assert_eq!(comment(b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G|!:&0'p| x"), "x");
}

/// A `!DAO!` that exists only by joining the text either side of a lifted altitude is not lifted, so
/// the text after the locator starts with it and the locator's space is missing.
#[test]
fn mic_e_a_dao_joined_across_an_altitude_is_text_after_the_locator() {
    for (line, comment) in [
        (&b"N0CALL>S32UVT:`(_fn\"Oj/`IO91/G!W1\"4e}2! hi"[..], "!W12! hi"),
        (&b"N0CALL>S32UVT:`(_fn\"Oj/`IO91SX/G!W1\"4e}2! hi"[..], "!W12! hi"),
    ] {
        let lenient = Packet::decode_tnc2(line, ParseOptions::LENIENT).unwrap();
        assert!(lenient.diagnostics.iter().any(|d| d.code == Code::MissingSpaceAfterLocator), "{}", String::from_utf8_lossy(line));
        let Data::MicE(report) = &lenient.data else { panic!("not Mic-E") };
        assert!(report.fields.dao.is_none());
        assert_eq!(report.fields.comment, comment);
        let strict = Packet::decode_tnc2(line, ParseOptions::STRICT).unwrap();
        assert!(strict.diagnostics.iter().any(|d| d.code == Code::MissingSpaceAfterLocator && d.severity == Severity::Error));
    }
}

/// A garbled timestamp whose seven bytes end in a time indicator and are followed by an uncompressed
/// position: the position after the seven bytes wins, even where the bytes after the DTI would read
/// as a compressed position (vectors README, "Timestamps that are not there").
#[test]
fn a_garbled_timestamp_before_an_uncompressed_position() {
    let lenient = |info: &str| Packet::decode_tnc2(format!("N0CALL>APZ001:{info}").as_bytes(), ParseOptions::LENIENT).unwrap();
    // Strict does not tolerate the timestamp: an error, and no position report.
    let rejected = |info: &str| {
        let packet = Packet::decode_tnc2(format!("N0CALL>APZ001:{info}").as_bytes(), ParseOptions::STRICT).unwrap();
        !matches!(packet.data, Data::Position(_))
            && packet.diagnostics.iter().any(|d| d.code == Code::MalformedTimestamp && d.severity == Severity::Error)
    };
    let report = |packet: &Packet| match &packet.data {
        Data::Position(r) => {
            (r.timestamp.is_none(), r.messaging, r.fields.compressed, r.fields.position.latitude, r.fields.position.ambiguity)
        }
        other => panic!("not a position report: {other:?}"),
    };
    for dti in ['@', '/'] {
        for seventh in ['z', '/', 'h'] {
            let line = format!("{dti}R30549{seventh}2831.07N/08142.92W_015/001g006t058r000p000P000h-5b10170");
            let packet = lenient(&line);
            let (no_timestamp, messaging, compressed, lat, _) = report(&packet);
            assert!(no_timestamp && !compressed && (lat - 28.517833).abs() < 1e-4, "{line}");
            assert_eq!(messaging, dti == '@');
            let warned: Vec<_> = packet.diagnostics.iter().filter(|d| d.code == Code::MalformedTimestamp).collect();
            assert_eq!(warned.len(), 1, "{line}");
            assert_eq!(warned[0].severity, Severity::Warning);
            assert!(rejected(&line), "{line}");
        }
    }
    // A lower-case hemisphere letter: the position decodes leniently, so it wins; strict rejects either way.
    let line = "@R30549z2831.07n/08142.92w_015/001g006";
    let (_, _, compressed, lat, _) = report(&lenient(line));
    assert!(!compressed && (lat - 28.517833).abs() < 1e-4);
    assert!(rejected(line));
    // Ambiguity in the following position.
    let (_, _, compressed, _, ambiguity) = report(&lenient("/R30549h2831.  N/08142.  W>"));
    assert!(!compressed);
    assert_eq!(ambiguity, 2);
    // A seventh byte that is not a time indicator: the reading straight after the DTI stands.
    let (_, _, compressed, _, _) = report(&lenient("@R30549x2831.07N/08142.92W_015/001"));
    assert!(compressed);
    // A compressed position after the seven bytes does not win over a compressed one straight after the DTI.
    let (_, _, compressed, lat, _) = report(&lenient("@R30549z/5L!!<*e7>7P["));
    assert!(compressed);
    assert!((lat - 28.517833).abs() > 1.0);
    // Too short for the new branch: nothing panics.
    assert!(!matches!(lenient("@R30549z").data, Data::Position(_)));
}

#[test]
fn kenwood_object_with_blanked_longitude_decimal() {
    let mut frame = vec![
        130, 160, 150, 96, 96, 106, 96, 154, 96, 168, 144, 134, 64, 226, 174, 146, 136, 138, 98, 64, 98, 174, 146, 136, 138, 100, 64, 99,
        3, 240,
    ];
    let information = b";Google   *400195z513 .  N/000 7  5W.Google 6PS\r";
    frame.extend_from_slice(information);

    let packet = Packet::decode_ax25(&frame, ParseOptions::LENIENT).unwrap();
    assert_eq!(packet.information, information);
    let Data::Object(report) = packet.data else {
        panic!("expected an object report, got {:?}", packet.diagnostics);
    };
    assert_eq!(report.name, "Google");
    assert_eq!(report.fields.position, Position { latitude: 51.5, longitude: -0.5, ambiguity: 4 });
    assert!(packet.diagnostics.iter().any(|d| d.code == Code::NonstandardLongitudeAmbiguity && d.severity == Severity::Warning));

    let options = ParseOptions::LENIENT.without(Code::NonstandardLongitudeAmbiguity);
    let rejected = Packet::decode_ax25(&frame, options).unwrap();
    assert!(matches!(rejected.data, Data::Unrecognized(_)));
    assert!(rejected.diagnostics.iter().any(|d| d.code == Code::NonstandardLongitudeAmbiguity && d.severity == Severity::Error));
}

#[test]
fn nonstandard_longitude_blanks_at_each_ambiguity_level() {
    for (coordinates, expected) in [
        ("5132.4 N/00037. 5W.", Position { latitude: 51.0 + 32.5 / 60.0, longitude: -37.5 / 60.0, ambiguity: 2 }),
        ("5132.  N/00037  5W.", Position { latitude: 51.0 + 32.5 / 60.0, longitude: -37.5 / 60.0, ambiguity: 2 }),
        ("513 .  N/000 7  5W.", Position { latitude: 51.5, longitude: -0.5, ambiguity: 4 }),
        ("51  .  N/000 7  5W.", Position { latitude: 51.5, longitude: -0.5, ambiguity: 4 }),
    ] {
        let frame = format!("M0THC>APK005:!{coordinates}");
        let packet = Packet::decode_tnc2(frame.as_bytes(), ParseOptions::LENIENT).unwrap();
        let Data::Position(report) = packet.data else {
            panic!("{coordinates}: {:?}", packet.diagnostics);
        };
        assert_eq!(report.fields.position, expected, "{coordinates}");
        assert!(packet.diagnostics.iter().any(|d| d.code == Code::NonstandardLongitudeAmbiguity));
        let strict = Packet::decode_tnc2(frame.as_bytes(), ParseOptions::STRICT).unwrap();
        assert!(matches!(strict.data, Data::Unrecognized(_)), "{coordinates}");
    }

    for coordinates in ["5132.45N/00037. 5W.", "51  .  N/00  7  5W."] {
        let frame = format!("M0THC>APK005:!{coordinates}");
        let packet = Packet::decode_tnc2(frame.as_bytes(), ParseOptions::LENIENT).unwrap();
        assert!(matches!(packet.data, Data::Unrecognized(_)), "{coordinates}");
    }
}
