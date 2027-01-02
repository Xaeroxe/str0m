use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use str0m::change::SdpOffer;
use str0m::media::{Direction, MediaKind, Mid, Pt, Rid};
use str0m::rtp::rtcp::Rtcp;
use str0m::rtp::{RawPacket, RtpWrite, Ssrc};
use str0m::{Event, Rtc, RtcError};

mod common;
use common::progress;
use common::{Peer, TestRtc, connect_l_r_with_rtc, init_crypto_default, init_log, negotiate};

fn send_frame(
    l: &mut TestRtc,
    r: &mut TestRtc,
    mid: Mid,
    rid: impl Into<Option<Rid>>,
    pt: Pt,
    seq: u64,
) -> Result<(), RtcError> {
    let at = l.last.max(r.last) + Duration::from_millis(10);
    l.direct_api()
        .stream_tx_by_mid(mid, rid.into())
        .unwrap()
        .write_rtp(
            RtpWrite::new(
                pt,
                seq.into(),
                (seq * 3000) as u32,
                at,
                &[0x10u8, 0x01, 0xaa][..],
            )
            .marker(true),
        );
    for _ in 0..100 {
        progress(l, r)?;
    }
    Ok(())
}

fn received_on(r: &TestRtc, ssrc: Ssrc, seq: u64) -> bool {
    r.events.iter().any(|(_, event)| match event {
        Event::RtpPacket(packet) => {
            packet.header.ssrc == ssrc && packet.header.sequence_number == seq as u16
        }
        _ => false,
    })
}

fn pair() -> (TestRtc, TestRtc) {
    init_log();
    init_crypto_default();
    let now = Instant::now();
    connect_l_r_with_rtc(
        Rtc::builder().set_rtp_mode(true).build(now),
        Rtc::builder().set_rtp_mode(true).build(now),
    )
}

#[test]
fn a_stray_packet_of_the_previous_ssrc_makes_no_second_stream() -> Result<(), RtcError> {
    let (mut l, mut r) = pair();
    let mid = "vid".into();
    let rid = "hi".into();
    let (first, second): (Ssrc, Ssrc) = (42.into(), 84.into());
    l.direct_api().declare_media(mid, MediaKind::Video);
    l.direct_api()
        .declare_stream_tx(first, None, mid, Some(rid));
    r.direct_api()
        .declare_media(mid, MediaKind::Video)
        .expect_rid_rx(rid);
    let pt = l.params_vp8().pt();

    send_frame(&mut l, &mut r, mid, rid, pt, 100)?;
    assert!(received_on(&r, first, 100));

    l.direct_api()
        .reset_stream_tx(mid, Some(rid), second, None)
        .expect("SSRC reset");
    send_frame(&mut l, &mut r, mid, rid, pt, 1)?;
    assert!(received_on(&r, second, 1));

    // A packet of the first SSRC, delayed past the change, arrives.
    l.direct_api()
        .reset_stream_tx(mid, Some(rid), first, None)
        .expect("back to the first SSRC");
    send_frame(&mut l, &mut r, mid, rid, pt, 101)?;
    l.direct_api()
        .reset_stream_tx(mid, Some(rid), second, None)
        .expect("on to the second SSRC again");
    send_frame(&mut l, &mut r, mid, rid, pt, 2)?;

    // It is dropped, the stream stays on the second SSRC, and there is no stream of the first.
    assert!(!received_on(&r, first, 101));
    assert!(received_on(&r, second, 2));
    let mut api = r.direct_api();
    assert!(api.stream_rx(&first).is_none());
    assert_eq!(api.stream_rx_by_mid(mid, Some(rid)).unwrap().ssrc(), second);
    Ok(())
}

#[test]
fn a_mid_keeps_the_sixteen_streams_that_received_last() -> Result<(), RtcError> {
    let (mut l, mut r) = pair();
    let mid = "vid".into();
    let rids: Vec<Rid> = (0..20).map(|n| format!("r{n}").as_str().into()).collect();
    l.direct_api().declare_media(mid, MediaKind::Video);
    let mut api = r.direct_api();
    let media = api.declare_media(mid, MediaKind::Video);
    for rid in &rids {
        media.expect_rid_rx(*rid);
    }
    for (n, rid) in rids.iter().enumerate() {
        l.direct_api()
            .declare_stream_tx((1000 + n as u32).into(), None, mid, Some(*rid));
    }
    let pt = l.params_vp8().pt();
    for (n, rid) in rids.iter().enumerate() {
        send_frame(&mut l, &mut r, mid, *rid, pt, 100 + n as u64)?;
    }
    let mut api = r.direct_api();
    let held: Vec<bool> = rids
        .iter()
        .map(|rid| api.stream_rx_by_mid(mid, Some(*rid)).is_some())
        .collect();
    // The four that received first made way for the four after them.
    let expected: Vec<bool> = (0..rids.len()).map(|n| n >= 4).collect();
    assert_eq!(held, expected);
    assert!(received_on(&r, 1019.into(), 119));
    Ok(())
}

/// A sender and a receiver negotiated by SDP, as the voice server and its clients are, with one
/// video section the sender sends on, first on `ssrc`.
fn negotiated(ssrc: Ssrc, rtx: Option<Ssrc>) -> Result<(TestRtc, TestRtc, Mid, Pt), RtcError> {
    init_log();
    init_crypto_default();
    let now = Instant::now();
    let mut l = TestRtc::new_with_rtc(
        Peer::Left.span(),
        Rtc::builder().set_rtp_mode(true).build(now),
    );
    let mut r = TestRtc::new_with_rtc(
        Peer::Right.span(),
        Rtc::builder()
            .set_rtp_mode(true)
            .enable_raw_packets(true)
            .build(now),
    );
    l.add_host_candidate((Ipv4Addr::new(1, 1, 1, 1), 1000).into());
    r.add_host_candidate((Ipv4Addr::new(2, 2, 2, 2), 2000).into());
    let mid = negotiate(&mut l, &mut r, |change| {
        change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None)
    });
    while !(l.is_connected() && r.is_connected()) {
        progress(&mut l, &mut r)?;
    }
    rename(&mut l, &mut r, mid, ssrc, rtx);
    let pt = l.params_vp8().pt();
    Ok((l, r, mid, pt))
}

/// Moves the sender's stream to `ssrc`, repaired by `rtx`, and names them in a renegotiation that
/// takes the section inactive and back, as the voice server's offers do when a camera is turned
/// off and on.
fn rename(l: &mut TestRtc, r: &mut TestRtc, mid: Mid, ssrc: Ssrc, rtx: Option<Ssrc>) {
    negotiate(l, r, |change| {
        change.set_direction(mid, Direction::Inactive)
    });
    move_to(l, mid, ssrc, rtx);
    negotiate(l, r, |change| {
        change.set_direction(mid, Direction::SendOnly)
    });
}

/// Moves the sender's stream to `ssrc`, repaired by `rtx`, without a renegotiation.
fn move_to(l: &mut TestRtc, mid: Mid, ssrc: Ssrc, rtx: Option<Ssrc>) {
    l.direct_api().reset_stream_tx(mid, None, ssrc, rtx);
}

/// The repair SSRC the tests pair with `ssrc`.
fn repair(ssrc: Ssrc) -> Option<Ssrc> {
    Some((*ssrc + 1).into())
}

#[test]
fn the_streams_of_a_mid_are_those_its_latest_description_names() -> Result<(), RtcError> {
    let ssrcs: Vec<Ssrc> = (0..40u32).map(|n| (1000 + 2 * n).into()).collect();
    let (mut l, mut r, mid, pt) = negotiated(ssrcs[0], repair(ssrcs[0]))?;
    for (n, ssrc) in ssrcs.iter().enumerate() {
        if n > 0 {
            rename(&mut l, &mut r, mid, *ssrc, repair(*ssrc));
        }
        let seq = 100 + n as u64;
        send_frame(&mut l, &mut r, mid, None, pt, seq)?;
        assert!(
            received_on(&r, *ssrc, seq),
            "SSRC {} of 40 is received",
            n + 1
        );
    }
    let mut api = r.direct_api();
    assert_eq!(api.stream_rx_by_mid(mid, None).unwrap().ssrc(), ssrcs[39]);
    for ssrc in &ssrcs[..39] {
        assert!(api.stream_rx(ssrc).is_none(), "no stream of {ssrc}");
    }
    Ok(())
}

#[test]
fn a_description_may_name_the_previous_ssrc_again_and_a_stray_packet_may_not()
-> Result<(), RtcError> {
    let (first, second): (Ssrc, Ssrc) = (1000.into(), 2000.into());
    let (mut l, mut r, mid, pt) = negotiated(first, repair(first))?;
    send_frame(&mut l, &mut r, mid, None, pt, 100)?;
    rename(&mut l, &mut r, mid, second, repair(second));
    send_frame(&mut l, &mut r, mid, None, pt, 200)?;
    assert!(received_on(&r, second, 200));

    // A packet of the first SSRC, delayed past the description naming the second, is dropped,
    // and the second goes on.
    move_to(&mut l, mid, first, repair(first));
    send_frame(&mut l, &mut r, mid, None, pt, 101)?;
    move_to(&mut l, mid, second, repair(second));
    send_frame(&mut l, &mut r, mid, None, pt, 201)?;
    assert!(!received_on(&r, first, 101));
    assert!(received_on(&r, second, 201));

    // A description naming the first again is followed.
    rename(&mut l, &mut r, mid, first, repair(first));
    send_frame(&mut l, &mut r, mid, None, pt, 102)?;
    assert!(received_on(&r, first, 102));
    let mut api = r.direct_api();
    assert_eq!(api.stream_rx_by_mid(mid, None).unwrap().ssrc(), first);
    assert!(api.stream_rx(&second).is_none());
    Ok(())
}

/// Whether the receiver asked for a resend of a packet of `ssrc`.
fn nacked(r: &TestRtc, ssrc: Ssrc) -> bool {
    r.events.iter().any(|(_, event)| {
        matches!(event.as_raw_packet(), Some(RawPacket::RtcpTx(Rtcp::Nack(n))) if n.ssrc == ssrc)
    })
}

/// Sends frames on the current SSRC with one missing in their numbering, from `seq`.
fn send_with_a_gap(
    l: &mut TestRtc,
    r: &mut TestRtc,
    mid: Mid,
    pt: Pt,
    seq: u64,
) -> Result<(), RtcError> {
    send_frame(l, r, mid, None, pt, seq)?;
    for seq in seq + 2..seq + 10 {
        send_frame(l, r, mid, None, pt, seq)?;
    }
    Ok(())
}

#[test]
fn a_stream_taken_over_gains_the_repair_stream_its_description_names() -> Result<(), RtcError> {
    let (first, second): (Ssrc, Ssrc) = (1000.into(), 2000.into());
    let (mut l, mut r, mid, pt) = negotiated(first, None)?;
    // The first negotiation's stream, which named a repair stream, was taken over for `first`:
    // NACK is held off as it is for a stream first made from a description without one.
    r.direct_api()
        .stream_rx(&first)
        .unwrap()
        .suppress_nack(true);
    send_frame(&mut l, &mut r, mid, None, pt, 100)?;
    rename(&mut l, &mut r, mid, second, repair(second));
    send_with_a_gap(&mut l, &mut r, mid, pt, 200)?;
    assert!(received_on(&r, second, 200));
    assert_eq!(
        r.direct_api().stream_rx(&second).unwrap().rtx(),
        repair(second)
    );
    assert!(nacked(&r, second));
    Ok(())
}

#[test]
fn a_stream_taken_over_loses_the_repair_stream_its_description_drops() -> Result<(), RtcError> {
    let (first, second): (Ssrc, Ssrc) = (1000.into(), 2000.into());
    let (mut l, mut r, mid, pt) = negotiated(first, repair(first))?;
    send_frame(&mut l, &mut r, mid, None, pt, 100)?;
    rename(&mut l, &mut r, mid, second, None);
    send_with_a_gap(&mut l, &mut r, mid, pt, 200)?;
    assert!(received_on(&r, second, 200));
    assert_eq!(r.direct_api().stream_rx(&second).unwrap().rtx(), None);
    assert!(!nacked(&r, second));
    Ok(())
}

/// Renegotiates as `rename` does, keeping the sender's SSRC, with its offer describing the repair
/// stream `rtx` for it, or none, whatever the sender has.
fn redescribe(l: &mut TestRtc, r: &mut TestRtc, mid: Mid, ssrc: Ssrc, rtx: Option<Ssrc>) {
    negotiate(l, r, |change| {
        change.set_direction(mid, Direction::Inactive)
    });
    let mut change = l.rtc.sdp_api();
    change.set_direction(mid, Direction::SendOnly);
    let (offer, pending) = change.apply().unwrap();
    let sdp = offer.to_sdp_string();
    let described = sdp
        .lines()
        .find_map(|line| line.strip_prefix("a=ssrc-group:FID "))
        .and_then(|group| group.split(' ').nth(1))
        .map(|repair| format!("a=ssrc:{repair} "));
    let mut lines: Vec<String> = Vec::new();
    for line in sdp.lines() {
        let repairs = described
            .as_ref()
            .is_some_and(|d| line.starts_with(d.as_str()));
        if line.starts_with("a=ssrc-group:FID ") || repairs {
            continue;
        }
        lines.push(line.to_string());
        let main = format!("a=ssrc:{ssrc} ");
        if let (Some(rtx), Some(rest)) = (rtx, line.strip_prefix(main.as_str())) {
            if rest.starts_with("cname:") {
                lines.push(format!("a=ssrc-group:FID {ssrc} {rtx}"));
            }
            lines.push(format!("a=ssrc:{rtx} {rest}"));
        }
    }
    let offer = SdpOffer::from_sdp_string(&(lines.join("\r\n") + "\r\n")).unwrap();
    let answer = r.rtc.sdp_api().accept_offer(offer).unwrap();
    l.rtc.sdp_api().accept_answer(pending, answer).unwrap();
}

#[test]
fn an_unchanged_ssrc_gains_the_repair_stream_its_description_adds() -> Result<(), RtcError> {
    let first: Ssrc = 1000.into();
    let (mut l, mut r, mid, pt) = negotiated(first, None)?;
    send_frame(&mut l, &mut r, mid, None, pt, 100)?;
    redescribe(&mut l, &mut r, mid, first, repair(first));
    send_with_a_gap(&mut l, &mut r, mid, pt, 200)?;
    assert!(received_on(&r, first, 200));
    assert_eq!(
        r.direct_api().stream_rx(&first).unwrap().rtx(),
        repair(first)
    );
    assert!(nacked(&r, first));
    Ok(())
}

#[test]
fn an_unchanged_ssrc_loses_the_repair_stream_its_description_drops() -> Result<(), RtcError> {
    let first: Ssrc = 1000.into();
    let (mut l, mut r, mid, pt) = negotiated(first, repair(first))?;
    send_frame(&mut l, &mut r, mid, None, pt, 100)?;
    redescribe(&mut l, &mut r, mid, first, None);
    send_with_a_gap(&mut l, &mut r, mid, pt, 200)?;
    assert!(received_on(&r, first, 200));
    assert_eq!(r.direct_api().stream_rx(&first).unwrap().rtx(), None);
    assert!(!nacked(&r, first));
    Ok(())
}

#[test]
fn a_description_naming_an_earlier_ssrc_again_keeps_its_rollover() -> Result<(), RtcError> {
    let (first, second): (Ssrc, Ssrc) = (1000.into(), 2000.into());
    let (mut l, mut r, mid, pt) = negotiated(first, repair(first))?;
    // The first SSRC's numbering wraps past 65535, into its second rollover.
    for seq in 65_530..65_540 {
        send_frame(&mut l, &mut r, mid, None, pt, seq)?;
    }
    assert!(received_on(&r, first, 65_539));
    rename(&mut l, &mut r, mid, second, repair(second));
    send_frame(&mut l, &mut r, mid, None, pt, 100)?;
    assert!(received_on(&r, second, 100));

    rename(&mut l, &mut r, mid, first, repair(first));
    send_frame(&mut l, &mut r, mid, None, pt, 65_540)?;
    assert!(received_on(&r, first, 65_540));
    Ok(())
}
