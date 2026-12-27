//! Two Opus payload types with different formats in one session, as an SFU offers a voice's
//! Opus and a stereo music Opus side by side, answered by a peer that answers both with the same
//! format of its own, as libwebrtc does. Each local payload type keeps its PT and format, each
//! section records both PTs as answered, and media crosses on each PT both ways.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use str0m::format::{Codec, FormatParams};
use str0m::media::{Direction, Frequency, MediaKind, Mid};
use str0m::rtp::{RtpWrite, SeqNo};
use str0m::{Event, Rtc, RtcError};

mod common;
use common::{Peer, TestRtc, init_crypto_default, init_log, progress};

const VOICE: u8 = 111;
const MUSIC: u8 = 109;

fn sfu(now: Instant) -> Rtc {
    let mut builder = Rtc::builder().set_rtp_mode(true).clear_codecs();
    if let Some(crypto) = Peer::Left.crypto_provider() {
        builder = builder.set_crypto_provider(crypto);
    }
    let codecs = builder.codec_config();
    codecs.add_config(
        VOICE.into(),
        None,
        Codec::Opus,
        Frequency::FORTY_EIGHT_KHZ,
        Some(2),
        FormatParams {
            min_p_time: Some(10),
            use_inband_fec: Some(true),
            use_dtx: Some(true),
            ..Default::default()
        },
    );
    codecs.add_config(
        MUSIC.into(),
        None,
        Codec::Opus,
        Frequency::FORTY_EIGHT_KHZ,
        Some(2),
        FormatParams {
            min_p_time: Some(10),
            use_inband_fec: Some(true),
            use_dtx: Some(false),
            stereo: Some(true),
            sprop_stereo: Some(true),
            ..Default::default()
        },
    );
    builder.build(now)
}

/// A peer listing Opus at both PTs with one format, as libwebrtc answers.
fn peer(now: Instant) -> Rtc {
    let mut builder = Rtc::builder().clear_codecs();
    if let Some(crypto) = Peer::Right.crypto_provider() {
        builder = builder.set_crypto_provider(crypto);
    }
    let codecs = builder.codec_config();
    for pt in [VOICE, MUSIC] {
        codecs.add_config(
            pt.into(),
            None,
            Codec::Opus,
            Frequency::FORTY_EIGHT_KHZ,
            Some(2),
            FormatParams {
                min_p_time: Some(10),
                use_inband_fec: Some(true),
                stereo: Some(true),
                ..Default::default()
            },
        );
    }
    builder.build(now)
}

#[test]
pub fn two_opus_formats_keep_their_pts() -> Result<(), RtcError> {
    init_log();
    init_crypto_default();

    let now = Instant::now();
    let mut l = TestRtc::new_with_rtc(Peer::Left.span(), sfu(now));
    let mut r = TestRtc::new_with_rtc(Peer::Right.span(), peer(now));
    l.set_forced_time_advance(Duration::from_millis(1));
    r.set_forced_time_advance(Duration::from_millis(1));
    l.add_host_candidate((Ipv4Addr::new(1, 1, 1, 1), 1000).into());
    r.add_host_candidate((Ipv4Addr::new(2, 2, 2, 2), 2000).into());

    // A section the SFU sends on first, where the peer's PTs bind it.
    let mut change = l.sdp_api();
    let music_out = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    let voice_in = change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
    let music_in = change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().unwrap();
    let answer = r.rtc.sdp_api().accept_offer(offer)?;
    l.rtc.sdp_api().accept_answer(pending, answer)?;

    let formats: Vec<(u8, Option<bool>)> = l
        .rtc
        .codec_config()
        .params()
        .iter()
        .map(|p| (*p.pt(), p.spec().format.stereo))
        .collect();
    assert_eq!(formats, [(VOICE, None), (MUSIC, Some(true))]);
    for mid in [music_out, voice_in, music_in] {
        let answered: Vec<u8> = l
            .rtc
            .media(mid)
            .unwrap()
            .remote_pts()
            .iter()
            .map(|p| **p)
            .collect();
        assert_eq!(answered, [VOICE, MUSIC], "{mid}");
    }

    loop {
        if l.is_connected() || r.is_connected() {
            break;
        }
        progress(&mut l, &mut r)?;
    }
    let max = l.last.max(r.last);
    l.last = max;
    r.last = max;

    let frame = vec![1_u8; 80];
    let mut seq: u64 = 0;
    loop {
        let wallclock = r.start + r.duration();
        let time = r.duration().into();
        r.writer(voice_in)
            .unwrap()
            .write(VOICE.into(), wallclock, time, frame.clone())?;
        r.writer(music_in)
            .unwrap()
            .write(MUSIC.into(), wallclock, time, frame.clone())?;
        {
            let wallclock = l.start + l.duration();
            let mut api = l.direct_api();
            let stream = api.stream_tx_by_mid(music_out, None).unwrap();
            stream.write_rtp(RtpWrite::new(
                MUSIC.into(),
                SeqNo::from(seq),
                (seq * 960) as u32,
                wallclock,
                frame.clone(),
            ));
        }
        seq += 1;
        progress(&mut l, &mut r)?;
        if l.duration() > Duration::from_secs(2) {
            break;
        }
    }

    let arrived = |mid: Mid| -> Vec<u8> {
        let mut pts: Vec<u8> = l
            .events
            .iter()
            .filter_map(|(_, e)| match e {
                Event::RtpPacket(p) if p.header.ext_vals.mid == Some(mid) => {
                    Some(*p.header.payload_type)
                }
                _ => None,
            })
            .collect();
        pts.dedup();
        pts
    };
    assert_eq!(arrived(voice_in), [VOICE]);
    assert_eq!(arrived(music_in), [MUSIC]);

    let mut played: Vec<u8> = r
        .events
        .iter()
        .filter_map(|(_, e)| match e {
            Event::MediaData(d) if d.mid == music_out => Some(*d.pt),
            _ => None,
        })
        .collect();
    played.dedup();
    assert_eq!(played, [MUSIC]);

    Ok(())
}

/// A peer with Opus at one PT answers both of the SFU's Opus formats with it. The one it names
/// binds the SFU's parameters of that PT; the other's stay as they were, unanswered.
#[test]
pub fn one_opus_answers_two_opus_formats() -> Result<(), RtcError> {
    init_log();
    init_crypto_default();

    let now = Instant::now();
    let mut builder = Rtc::builder().clear_codecs().enable_opus(true, false);
    if let Some(crypto) = Peer::Right.crypto_provider() {
        builder = builder.set_crypto_provider(crypto);
    }
    let mut l = TestRtc::new_with_rtc(Peer::Left.span(), sfu(now));
    let mut r = TestRtc::new_with_rtc(Peer::Right.span(), builder.build(now));
    l.set_forced_time_advance(Duration::from_millis(1));
    r.set_forced_time_advance(Duration::from_millis(1));
    l.add_host_candidate((Ipv4Addr::new(1, 1, 1, 1), 1000).into());
    r.add_host_candidate((Ipv4Addr::new(2, 2, 2, 2), 2000).into());

    let mut change = l.sdp_api();
    let music_out = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    let voice_in = change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().unwrap();
    let answer = r.rtc.sdp_api().accept_offer(offer)?;
    l.rtc.sdp_api().accept_answer(pending, answer)?;

    let pts: Vec<u8> = l
        .rtc
        .codec_config()
        .params()
        .iter()
        .map(|p| *p.pt())
        .collect();
    assert_eq!(pts, [VOICE, MUSIC]);
    for mid in [music_out, voice_in] {
        let answered: Vec<u8> = l
            .rtc
            .media(mid)
            .unwrap()
            .remote_pts()
            .iter()
            .map(|p| **p)
            .collect();
        assert_eq!(answered, [VOICE], "{mid}");
    }

    loop {
        if l.is_connected() || r.is_connected() {
            break;
        }
        progress(&mut l, &mut r)?;
    }
    let max = l.last.max(r.last);
    l.last = max;
    r.last = max;

    let frame = vec![1_u8; 80];
    let mut seq: u64 = 0;
    loop {
        let wallclock = r.start + r.duration();
        let time = r.duration().into();
        r.writer(voice_in)
            .unwrap()
            .write(VOICE.into(), wallclock, time, frame.clone())?;
        {
            let wallclock = l.start + l.duration();
            let mut api = l.direct_api();
            let stream = api.stream_tx_by_mid(music_out, None).unwrap();
            stream.write_rtp(RtpWrite::new(
                VOICE.into(),
                SeqNo::from(seq),
                (seq * 960) as u32,
                wallclock,
                frame.clone(),
            ));
        }
        seq += 1;
        progress(&mut l, &mut r)?;
        if l.duration() > Duration::from_secs(2) {
            break;
        }
    }

    assert!(l.events.iter().any(|(_, e)| matches!(
        e,
        Event::RtpPacket(p) if p.header.ext_vals.mid == Some(voice_in) && *p.header.payload_type == VOICE
    )));
    assert!(r.events.iter().any(|(_, e)| matches!(
        e,
        Event::MediaData(d) if d.mid == music_out && *d.pt == VOICE
    )));

    Ok(())
}
