use super::*;

#[test]
fn slcan_and_text_round_trip_including_low_extended_id_and_remote() {
    for (wire, text) in [
        ("t1232AA0F", "123#AA0F"),
        ("T00000123200FF", "00000123#00FF"),
        ("T1FFFFFFF80011223344556677", "1FFFFFFF#0011223344556677"),
        ("t0000", "000#"),
        ("r7FF4", "7FF#R4"),
        ("R18DAF1108", "18DAF110#R8"),
    ] {
        let frame = Frame::parse(wire).unwrap();
        assert_eq!(frame.encode(true), wire);
        assert_eq!(frame.encode(false), text);
        assert_eq!(Frame::parse(text), Some(frame));
    }
}

#[test]
fn log_adapters_and_optional_timestamp() {
    let frame = Frame::new("0x123", false, "af 3b", None);
    assert!(frame.is_some());
    for line in [
        "t1232af3b001F\r",
        "(123.456) can0 123#af3B",
        "vcan0 123 [2] AF 3b",
        "0x123: af 3b",
        "123 AF3B",
    ] {
        assert_eq!(Frame::parse(line), frame);
    }
    assert_eq!(
        Frame::parse("can0 009 [5] remote request"),
        Frame::parse("r0095")
    );
}

#[test]
fn invalid_ids_dlc_and_data_are_not_truncated() {
    for line in [
        "",
        "t",
        "t1231F",
        "t0x11FF",
        "0x0x123#01",
        "123:: AB",
        "t12310100",
        "t123999",
        "r1232AA",
        "T200000000",
        "t8000",
        "t1230zzzz",
        "123#ABC",
        "123##0",
        "can0 123 [2] 00",
        "123#R9",
        "123#001122334455667788",
        "0x123",
        "123: A B",
        "T汉字",
    ] {
        assert!(Frame::parse(line).is_none(), "{line}");
    }
    assert!(Frame::new("123", false, "A B", None).is_none());
    assert!(Frame::new("800", false, "", None).is_none());
    assert!(Frame::new("123", true, "AA", Some(1)).is_none());
}

fn decode(db: &Dbc, text: &str) -> Decoded {
    Frame::parse(text).unwrap().decode(Some(db))
}

#[test]
fn intel_signed_cross_byte_scaling_and_units() {
    let db =
        Dbc::parse("BO_ 291 Drive: 2 ECU\n SG_ Temp : 4|12@1- (0.5,-40) [-40|180] \"degC\" Host")
            .unwrap();
    let d = decode(&db, "t1232C0FF");
    let r = &d.signals[0];
    assert_eq!((&*r.name, &*r.unit, r.value), ("Temp", "degC", -42.0));
    assert!(decode(&db, "123#20").signals.is_empty());
    assert!(decode(&db, "123#R2").signals.is_empty());
    assert!(decode(&db, "00000123#C0FF").signals.is_empty());
}

#[test]
fn motorola_unsigned_and_signed_cross_byte() {
    let db = Dbc::parse("BO_ 2147483939 Board: 3 ECU\n SG_ Speed : 3|12@0+ (0.25,1) [0|5000] \"km/h\" ECU\n SG_ Diff : 15|10@0- (1,0) [-512|511] \"\" ECU").unwrap();
    let d = decode(&db, "00000123#A1FFC0");
    assert_eq!(d.signals[0].value, 511.0 * 0.25 + 1.0);
    assert_eq!(d.signals[1].value, -1.0);
    assert!(decode(&db, "123#A1FFC0").signals.is_empty());
}

#[test]
fn sixty_four_bits_and_rejected_layouts() {
    let db = Dbc::parse("BO_ 0 Bits: 8 ECU\n SG_ Wide : 7|64@0- (1,0) \"\" ECU").unwrap();
    assert_eq!(decode(&db, "000#FFFFFFFFFFFFFFFE").signals[0].value, -2.0);
    for bit in ["0|0@1+", "7|65@0+", "63|2@1+", "56|2@0+", "2|5@2+"] {
        let text = format!("BO_ 1 Test: 8 ECU\n SG_ Val : {bit} (1,0) \"\" ECU");
        assert_eq!(Dbc::parse(&text).err(), Some(2));
    }
    assert_eq!(Dbc::parse("VERSION \"\"").err(), Some(0));
    assert_eq!(
        Dbc::parse("BO_ 1 Test: 8 ECU\n SG_ Val m0 : 0|8@1+ (1,0) \"\" ECU").err(),
        Some(2)
    );
}

#[test]
fn frontend_contract_uses_hex_strings_and_preserves_signal_units() {
    let db =
        Dbc::parse("BO_ 291 Drive: 2 ECU\n SG_ Temp : 4|12@1- (0.5,-40) [-40|180] \"degC\" Host")
            .unwrap();
    let response = serde_json::to_value(decode(&db, "t1232C0FF")).unwrap();
    assert_eq!(
        response,
        serde_json::json!({
            "id": "123", "data": "C0FF", "dlc": 2, "remote": false,
            "signals": [{"name":"Temp","value":-42.0,"unit":"degC"}]
        })
    );
}
