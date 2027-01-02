use std::{fs::File, io::Cursor, num::NonZeroU64};

use matroska_demuxer::{
    ContentCompAlgo, ContentEncodingValue, DemuxError, ElementId, Frame, MatrixCoefficients,
    MatroskaFile, OpenOptions, Primaries, TrackEntry, TrackType, TransferCharacteristics,
};

#[test]
fn reject_oversized_string_element() {
    let data: Vec<u8> = vec![
        0x1A, 0x45, 0xDF, 0xA3, 0x8A, 0x42, 0x82, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE,
    ];
    let result = MatroskaFile::open(Cursor::new(data));
    assert!(result.is_err());
}

#[test]
fn unknown_size_master_element_at_end_of_stream() {
    let data: Vec<u8> = vec![0x1A, 0x45, 0xDF, 0xA3, 0xFF];
    let result = MatroskaFile::open(Cursor::new(data));
    assert!(matches!(
        result,
        Err(DemuxError::ElementNotFound(ElementId::DocType))
    ));
}

#[test]
fn unknown_size_master_element_collects_children() {
    let data: Vec<u8> = vec![
        0x1A, 0x45, 0xDF, 0xA3, 0xFF, 0x42, 0x82, 0x88, 0x6D, 0x61, 0x74, 0x72, 0x6F, 0x73, 0x6B,
        0x61, 0x42, 0x87, 0x81, 0x04, 0x42, 0x85, 0x81, 0x02,
    ];
    let result = MatroskaFile::open(Cursor::new(data));
    assert!(matches!(result, Err(DemuxError::IoError(_))));
}

/// The data of the Segment in `simple.mkv` starts at this offset with a SeekHead.
const SIMPLE_SEGMENT_DATA_OFFSET: usize = 0x34;

/// The Void element after the SeekHead in `simple.mkv` starts at this offset.
const SIMPLE_VOID_OFFSET: usize = 0x84;

#[test]
fn crc32_before_seek_head() {
    let mut data = std::fs::read("tests/data/simple.mkv").unwrap();
    assert_eq!(
        &data[SIMPLE_SEGMENT_DATA_OFFSET..SIMPLE_SEGMENT_DATA_OFFSET + 4],
        &[0x11, 0x4D, 0x9B, 0x74]
    );
    assert_eq!(
        &data[SIMPLE_VOID_OFFSET..SIMPLE_VOID_OFFSET + 3],
        &[0xEC, 0x4F, 0xB0]
    );

    // A CRC-32 element of 6 bytes goes in front of the SeekHead. The Void element
    // gives up 6 bytes of its data. All other elements keep their offsets.
    let seek_head = data[SIMPLE_SEGMENT_DATA_OFFSET..SIMPLE_VOID_OFFSET].to_vec();
    let crc32 = [0xBF, 0x84, 0x00, 0x00, 0x00, 0x00];
    let void_header = [0xEC, 0x4F, 0xAA];
    let mut patched = Vec::with_capacity(SIMPLE_VOID_OFFSET + 9 - SIMPLE_SEGMENT_DATA_OFFSET);
    patched.extend_from_slice(&crc32);
    patched.extend_from_slice(&seek_head);
    patched.extend_from_slice(&void_header);
    data.splice(SIMPLE_SEGMENT_DATA_OFFSET..SIMPLE_VOID_OFFSET + 9, patched);

    let mut mkv = MatroskaFile::open(Cursor::new(data)).unwrap();
    assert_eq!(mkv.tracks().len(), 2);

    let mut frame = Frame::default();
    let mut count = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        count += 1;
    }
    assert_eq!(count, 74);
}

#[test]
fn corrupt_seek_head_id_read_as_crc32() {
    let mut data = std::fs::read("tests/data/simple.mkv").unwrap();
    assert_eq!(data[SIMPLE_SEGMENT_DATA_OFFSET], 0x11);
    data[SIMPLE_SEGMENT_DATA_OFFSET] = 0xBF;

    // The result depends on the bytes that follow. Opening the file must terminate.
    let _ = MatroskaFile::open(Cursor::new(data));
}

fn ebml_element(id: &[u8], payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < 127);
    let mut out = Vec::with_capacity(id.len() + 1 + payload.len());
    out.extend_from_slice(id);
    out.push(0x80 | (payload.len() as u8));
    out.extend_from_slice(payload);
    out
}

fn ebml_uint(id: &[u8], value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let start = bytes
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(bytes.len() - 1);
    ebml_element(id, &bytes[start..])
}

fn simple_block(track: u8, rel_ts: i16, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.push(0x80 | track);
    body.extend_from_slice(&rel_ts.to_be_bytes());
    body.push(0x80); // keyframe flag
    body.extend_from_slice(payload);
    ebml_element(&[0xA3], &body)
}

#[test]
fn seek_with_cue_relative_position_in_later_cluster() {
    // EBML header: DocType = "matroska", DocTypeVersion = 4, DocTypeReadVersion = 2.
    let mut ebml_body = Vec::new();
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0x82], b"matroska"));
    ebml_body.extend_from_slice(&ebml_uint(&[0x42, 0x87], 4));
    ebml_body.extend_from_slice(&ebml_uint(&[0x42, 0x85], 2));
    let ebml_header = ebml_element(&[0x1A, 0x45, 0xDF, 0xA3], &ebml_body);

    // Info: TimestampScale = 1_000_000 (1 ms), MuxingApp, WritingApp.
    let mut info_body = Vec::new();
    info_body.extend_from_slice(&ebml_uint(&[0x2A, 0xD7, 0xB1], 1_000_000));
    info_body.extend_from_slice(&ebml_element(&[0x4D, 0x80], b"test"));
    info_body.extend_from_slice(&ebml_element(&[0x57, 0x41], b"test"));
    let info = ebml_element(&[0x15, 0x49, 0xA9, 0x66], &info_body);

    // Tracks: single video track #1.
    let mut track_entry_body = Vec::new();
    track_entry_body.extend_from_slice(&ebml_uint(&[0xD7], 1)); // TrackNumber
    track_entry_body.extend_from_slice(&ebml_uint(&[0x73, 0xC5], 1)); // TrackUID
    track_entry_body.extend_from_slice(&ebml_uint(&[0x83], 1)); // TrackType = video
    track_entry_body.extend_from_slice(&ebml_element(&[0x86], b"V_TEST")); // CodecID
    let track_entry = ebml_element(&[0xAE], &track_entry_body);
    let tracks = ebml_element(&[0x16, 0x54, 0xAE, 0x6B], &track_entry);

    // Cluster 1 at timestamp 0 with two blocks.
    let c1_ts = ebml_uint(&[0xE7], 0);
    let c1_b0 = simple_block(1, 0, b"c1f0");
    let c1_b1 = simple_block(1, 100, b"c1f1");
    let c1_b0_rel = c1_ts.len() as u64;
    let mut c1_body = Vec::new();
    c1_body.extend_from_slice(&c1_ts);
    c1_body.extend_from_slice(&c1_b0);
    c1_body.extend_from_slice(&c1_b1);
    let cluster1 = ebml_element(&[0x1F, 0x43, 0xB6, 0x75], &c1_body);

    // Cluster 2 at timestamp 1000 with two blocks.
    let c2_ts = ebml_uint(&[0xE7], 1000);
    let c2_b0 = simple_block(1, 0, b"c2f0");
    let c2_b1 = simple_block(1, 500, b"c2f1");
    let c2_b0_rel = c2_ts.len() as u64;
    let c2_b1_rel = (c2_ts.len() + c2_b0.len()) as u64;
    let mut c2_body = Vec::new();
    c2_body.extend_from_slice(&c2_ts);
    c2_body.extend_from_slice(&c2_b0);
    c2_body.extend_from_slice(&c2_b1);
    let cluster2 = ebml_element(&[0x1F, 0x43, 0xB6, 0x75], &c2_body);

    // Segment layout (all offsets relative to Segment data start):
    // [Info][Tracks][Cluster1][Cluster2][Cues]
    let cluster1_pos = (info.len() + tracks.len()) as u64;
    let cluster2_pos = cluster1_pos + cluster1.len() as u64;

    let cue_point = |time: u64, cluster_pos: u64, rel_pos: u64| {
        let mut tp = Vec::new();
        tp.extend_from_slice(&ebml_uint(&[0xF7], 1)); // CueTrack
        tp.extend_from_slice(&ebml_uint(&[0xF1], cluster_pos)); // CueClusterPosition
        tp.extend_from_slice(&ebml_uint(&[0xF0], rel_pos)); // CueRelativePosition
        let mut cp = Vec::new();
        cp.extend_from_slice(&ebml_uint(&[0xB3], time)); // CueTime
        cp.extend_from_slice(&ebml_element(&[0xB7], &tp)); // CueTrackPositions
        ebml_element(&[0xBB], &cp)
    };

    let mut cues_body = Vec::new();
    cues_body.extend_from_slice(&cue_point(0, cluster1_pos, c1_b0_rel));
    cues_body.extend_from_slice(&cue_point(1000, cluster2_pos, c2_b0_rel));
    cues_body.extend_from_slice(&cue_point(1500, cluster2_pos, c2_b1_rel));
    let cues = ebml_element(&[0x1C, 0x53, 0xBB, 0x6B], &cues_body);

    let mut segment_body = Vec::new();
    segment_body.extend_from_slice(&info);
    segment_body.extend_from_slice(&tracks);
    segment_body.extend_from_slice(&cluster1);
    segment_body.extend_from_slice(&cluster2);
    segment_body.extend_from_slice(&cues);

    // Use a 2-byte VINT size for Segment so it easily holds segment_body.
    let seg_len = segment_body.len();
    assert!(seg_len < 0x3FFF);
    let mut data = ebml_header;
    data.extend_from_slice(&[0x18, 0x53, 0x80, 0x67]); // Segment ID
    data.push(0x40 | ((seg_len >> 8) as u8));
    data.push((seg_len & 0xFF) as u8);
    data.extend_from_slice(&segment_body);

    let mut mkv = MatroskaFile::open(Cursor::new(data)).unwrap();
    let mut frame = Frame::default();

    mkv.seek(1000).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 1000);
    assert_eq!(frame.data, b"c2f0");

    mkv.seek(1500).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 1500);
    assert_eq!(frame.data, b"c2f1");

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);
    assert_eq!(frame.data, b"c1f0");
}

#[test]
pub fn parse_simple_mkv() {
    let file = File::open("tests/data/simple.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    let chapters = mkv.chapters().unwrap()[0].chapter_atoms();
    assert_eq!(chapters[0].uid().get(), 1067995727130785153);
    assert_eq!(chapters[0].time_start(), 0);
    assert_eq!(chapters[0].time_end(), None);
    assert_eq!(chapters[0].displays()[0].string(), "Intro");
    assert_eq!(chapters[0].displays()[0].language(), None);
    assert_eq!(chapters[0].displays()[0].language_ietf(), Some("en"));
    assert_eq!(chapters[0].displays()[0].country(), None);

    let tags = mkv.tags().unwrap();
    assert_eq!(tags[0].targets().unwrap().target_type_value().unwrap(), 50);
    assert_eq!(tags[0].simple_tags()[0].name(), "ENCODER");
    assert_eq!(tags[0].simple_tags()[0].string().unwrap(), "Lavf58.76.100");

    let mut frame = Frame::default();

    let mut count = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        count += 1;
    }
    assert_eq!(count, 74);

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(3).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 3);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_hdr_mkv() {
    let file = File::open("tests/data/hdr.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    let video_tracks: Vec<TrackEntry> = mkv
        .tracks()
        .iter()
        .filter(|t| t.track_type() == TrackType::Video)
        .cloned()
        .collect();

    let video = video_tracks[0].video().unwrap();

    assert_eq!(video.pixel_width().get(), 3840);
    assert_eq!(video.pixel_height().get(), 2160);

    let colour = video.colour().unwrap();

    assert_eq!(
        colour.transfer_characteristics().unwrap(),
        TransferCharacteristics::Bt2100
    );
    assert_eq!(
        colour.matrix_coefficients().unwrap(),
        MatrixCoefficients::Bt2020Ncl
    );
    assert_eq!(colour.primaries().unwrap(), Primaries::Bt2020);

    let metadata = colour.mastering_metadata().unwrap();

    assert!((1000.0 - metadata.luminance_max().unwrap()).abs() < f64::EPSILON);
    assert!((0.009999999776482582 - metadata.luminance_min().unwrap()).abs() < f64::EPSILON);

    let mut frame = Frame::default();
    let mut count = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        count += 1;
    }
    assert_eq!(count, 9);

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(45).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 45);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_multi_seekhead_mkv() {
    let file = File::open("tests/data/multi_seekhead.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    let info = mkv.info();
    assert_eq!(info.title(), Some("Big Buck Bunny"));

    let chapters = mkv.chapters().unwrap()[0].chapter_atoms();
    assert_eq!(chapters[0].uid().get(), 1067995727130785153);
    assert_eq!(chapters[0].time_start(), 0);
    assert_eq!(chapters[0].time_end(), None);
    assert_eq!(chapters[0].displays()[0].string(), "Intro");
    assert_eq!(chapters[0].displays()[0].language(), None);
    assert_eq!(chapters[0].displays()[0].language_ietf(), Some("en"));
    assert_eq!(chapters[0].displays()[0].country(), None);

    let tags = mkv.tags().unwrap();
    assert_eq!(tags[0].simple_tags()[0].name(), "ENCODER");
    assert_eq!(tags[0].simple_tags()[0].string().unwrap(), "Lavf58.76.100");

    let tracks = mkv.tracks();
    assert_eq!(tracks[0].name(), None);
    assert_eq!(tracks[1].name(), Some("Original"));

    let mut frame = Frame::default();

    let mut count = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        count += 1;
    }
    assert_eq!(count, 74);

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(3).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 3);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_no_cluster_position_mkv() {
    let file = File::open("tests/data/no_cluster_position.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    let info = mkv.info();
    assert_eq!(
        info.title(),
        Some("no cluster in seekhead and Tracks after Cluster")
    );

    let tracks = mkv.tracks();
    assert_eq!(tracks[0].name(), None);
    assert_eq!(tracks[1].name(), None);
    assert_eq!(tracks[2].language(), None);
    assert_eq!(
        tracks[2].name(),
        Some("Big Buck Bunny (code-named Project Peach) is a 2008 animated comedy short film featuring animals of the forest, made by the Blender Institute, part of the Blender Foundation. Like the foundation's previous film, Elephants Dream, the film was made using Blender, a free and open-source software application for 3D computer modeling and animation developed by the same foundation.")
    );
    assert_eq!(tracks[3].language(), Some("cze"));
    assert_eq!(
        tracks[3].name(),
        Some("Big Buck Bunny je krátký animovaný film z institutu Blender, části nadace Blender.")
    );
    assert_eq!(tracks[4].language(), Some("ger"));
    assert_eq!(
        tracks[4].name(),
        Some("Big Buck Bunny ist ein computergenerierter Kurzfilm, der hauptsächlich unter Verwendung von freier Software hergestellt wurde, insbesondere der 3D-Grafiksoftware Blender.")
    );
    assert_eq!(tracks[5].language(), Some("fre"));
    assert_eq!(
        tracks[5].name(),
        Some("Ce film s'inscrit dans la lignée directe du court-métrage Elephants Dream, produit en 2005-2006. Orchestré une nouvelle fois par la Fondation Blender sous le nom de projet pêche, il vise à produire un court métrage exclusivement avec des logiciels libres dont principalement Blender.")
    );
    assert_eq!(tracks[6].language(), Some("por"));
    assert_eq!(tracks[6].name(), None);
    assert_eq!(tracks[7].language(), Some("spa"));
    assert_eq!(
        tracks[7].name(),
        Some("Big Buck Bunny es un corto animado del Instituto Blender; el cual es parte de la Fundación Blender.\u{200b} Como la película previa de la fundación, Elephants Dream, esta película se ha realizado usando software libre. El trabajo comenzó en octubre de 2007 y la película se estrenó del 10 de abril de 2008 en Ámsterdam.")
    );

    let mut frame = Frame::default();

    let mut count = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        count += 1;
    }
    assert_eq!(count, 80);

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(3).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 3);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_subtitle_mkv() {
    let file = File::open("tests/data/subtitles.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    let info = mkv.info();
    assert_eq!(info.title(), Some("Big Buck Bunny"));

    let tracks = mkv.tracks();
    assert_eq!(tracks[0].name(), None);
    assert_eq!(tracks[1].name(), None);
    assert_eq!(tracks[1].codec_id(), "S_TEXT/UTF8");
    assert_eq!(tracks[1].language(), None);
    assert!(tracks[1].flag_default());
    assert_eq!(tracks[2].name(), None);
    assert_eq!(tracks[2].codec_id(), "S_TEXT/UTF8");
    assert_eq!(tracks[2].language(), Some("fre"));
    assert!(!tracks[2].flag_default());

    let mut frame = Frame::default();

    let mut count = 0;
    let mut sub_idx = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        if (frame.track == 2 || frame.track == 3) && sub_idx < 2 {
            sub_idx += 1;
            assert_eq!(frame.timestamp, 580);
            assert_eq!(frame.duration, Some(1820));
            assert_eq!(
                std::str::from_utf8(&frame.data).unwrap(),
                "<i>Big Buck Bunny</i>"
            );
        } else if frame.track == 2 && sub_idx == 2 {
            assert_eq!(frame.timestamp, 2540);
            assert_eq!(frame.duration, Some(2220));
            let frame_content = std::str::from_utf8(&frame.data).unwrap();
            assert_eq!(
                frame_content,
                "An animated comedy short film\r\nmade by the Blender Institute."
            );
        } else if frame.track == 3 && sub_idx == 2 {
            assert_eq!(frame.timestamp, 2540);
            assert_eq!(frame.duration, Some(2220));
            let frame_content = std::str::from_utf8(&frame.data).unwrap();
            assert_eq!(
                frame_content,
                "Un court métrage d'annimation\r\ncréer par le Blender Institute."
            );
        }
        count += 1;
    }
    assert_eq!(count, 154);

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(3).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 40); // The second frame is at 40ms

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_subtitles_pgs_mkv() {
    let file = File::open("tests/data/subtitles_pgs.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    let info = mkv.info();
    assert_eq!(info.title(), Some("Big Buck Bunny"));

    let tracks = mkv.tracks();
    assert_eq!(tracks[0].name(), None);
    assert_eq!(tracks[1].name(), None);
    assert_eq!(tracks[1].codec_id(), "S_HDMV/PGS");
    assert_eq!(tracks[1].language(), None);
    assert!(tracks[1].flag_default());
    assert_eq!(tracks[2].name(), None);
    assert_eq!(tracks[2].codec_id(), "S_HDMV/PGS");
    assert_eq!(tracks[2].language(), Some("fre"));
    assert!(!tracks[2].flag_default());

    assert!(matches!(
        mkv.tracks()[1].content_encodings().unwrap()[0].encoding(),
        ContentEncodingValue::Compression(comp) if comp.algo() == ContentCompAlgo::Zlib
    ));

    assert!(matches!(
        mkv.tracks()[2].content_encodings().unwrap()[0].encoding(),
        ContentEncodingValue::Compression(comp) if comp.algo() == ContentCompAlgo::Zlib
    ));

    let mut frame = Frame::default();

    let mut count = 0;
    let mut track2_sub_idx = 0;
    let mut track3_sub_idx = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        if frame.track == 2 && track2_sub_idx == 0 {
            track2_sub_idx += 1;
            assert_eq!(frame.timestamp, 580);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 2921);
        } else if frame.track == 3 && track3_sub_idx == 0 {
            track3_sub_idx += 1;
            assert_eq!(frame.timestamp, 580);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 2677);
        } else if frame.track == 2 && track2_sub_idx == 1 {
            track2_sub_idx += 1;
            assert_eq!(frame.timestamp, 2400);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 36);
        } else if frame.track == 3 && track3_sub_idx == 1 {
            track3_sub_idx += 1;
            assert_eq!(frame.timestamp, 2400);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 36);
        } else if frame.track == 2 && track2_sub_idx == 2 {
            track2_sub_idx += 1;
            assert_eq!(frame.timestamp, 2540);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 7059);
        } else if frame.track == 3 && track3_sub_idx == 2 {
            track3_sub_idx += 1;
            assert_eq!(frame.timestamp, 2540);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 6990);
        } else if frame.track == 2 && track2_sub_idx == 3 {
            track2_sub_idx += 1;
            assert_eq!(frame.timestamp, 4760);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 36);
        } else if frame.track == 3 && track3_sub_idx == 13 {
            track3_sub_idx += 1;
            assert_eq!(frame.timestamp, 4760);
            assert_eq!(frame.duration, None);
            assert_eq!(frame.data.len(), 36);
        }
        count += 1;
    }
    assert_eq!(count, 158);

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(3).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 40); // The second frame is at 40ms

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_subtitles_vobsub_mkv() {
    let file = File::open("tests/data/subtitles_vobsub.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    let info = mkv.info();
    assert_eq!(info.title(), Some("Big Buck Bunny"));

    let tracks = mkv.tracks();
    assert_eq!(tracks[0].name(), None);
    assert_eq!(tracks[1].name(), None);
    assert_eq!(tracks[1].codec_id(), "S_VOBSUB");
    assert_eq!(tracks[1].language(), None);
    assert!(tracks[1].flag_default());
    assert_eq!(tracks[2].name(), None);
    assert_eq!(tracks[2].codec_id(), "S_VOBSUB");
    assert_eq!(tracks[2].language(), Some("fre"));
    assert!(!tracks[2].flag_default());

    assert!(matches!(
        mkv.tracks()[1].content_encodings().unwrap()[0].encoding(),
        ContentEncodingValue::Compression(comp) if comp.algo() == ContentCompAlgo::Zlib
    ));

    assert!(matches!(
        mkv.tracks()[2].content_encodings().unwrap()[0].encoding(),
        ContentEncodingValue::Compression(comp) if comp.algo() == ContentCompAlgo::Zlib
    ));

    let mut frame = Frame::default();

    let mut count = 0;
    let mut track2_sub_idx = 0;
    let mut track3_sub_idx = 0;
    while mkv.next_frame(&mut frame).unwrap() {
        if frame.track == 2 && track2_sub_idx == 0 {
            track2_sub_idx += 1;
            assert_eq!(frame.timestamp, 580);
            assert_eq!(frame.duration, Some(1809));
            assert_eq!(frame.data.len(), 803);
        } else if frame.track == 3 && track3_sub_idx == 0 {
            track3_sub_idx += 1;
            assert_eq!(frame.timestamp, 580);
            assert_eq!(frame.duration, Some(1809));
            assert_eq!(frame.data.len(), 803);
        } else if frame.track == 2 && track2_sub_idx == 1 {
            track2_sub_idx += 1;
            assert_eq!(frame.timestamp, 2540);
            assert_eq!(frame.duration, Some(2219));
            assert_eq!(frame.data.len(), 2610);
        } else if frame.track == 3 && track3_sub_idx == 1 {
            track3_sub_idx += 1;
            assert_eq!(frame.timestamp, 2540);
            assert_eq!(frame.duration, Some(2219));
            assert_eq!(frame.data.len(), 2540);
        }
        count += 1;
    }
    assert_eq!(count, 154);

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(3).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 40); // The second frame is at 40ms

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test1_mkv() {
    let file = File::open("tests/data/test1.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().version(), None);
    assert_eq!(mkv.ebml_header().read_version(), None);
    assert_eq!(mkv.ebml_header().doc_type(), "matroska");
    assert_eq!(mkv.ebml_header().doc_type_version(), 2);
    assert_eq!(mkv.ebml_header().doc_type_read_version(), 2);
    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(1000000).unwrap()
    );
    assert!((87336.0 - mkv.info().duration().unwrap()).abs() < f64::EPSILON);
    assert_eq!(
        mkv.info().muxing_app(),
        "libebml2 v0.10.0 + libmatroska2 v0.10.1"
    );
    assert_eq!(mkv.info().date_utc().unwrap(), 304068183000000000);
    assert_eq!(mkv.info().writing_app(), "mkclean 0.5.5 ru from libebml v1.0.0 + libmatroska v1.0.0 + mkvmerge v4.1.1 ('Bouncin' Back') built on Jul  3 2010 22:54:08");

    assert_eq!(mkv.tracks().len(), 2);

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(180).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 192);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test2_mkv() {
    let file = File::open("tests/data/test2.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().version(), None);
    assert_eq!(mkv.ebml_header().read_version(), None);
    assert_eq!(mkv.ebml_header().doc_type(), "matroska");
    assert_eq!(mkv.ebml_header().doc_type_version(), 2);
    assert_eq!(mkv.ebml_header().doc_type_read_version(), 2);
    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(100000).unwrap()
    );
    assert!((475090.0 - mkv.info().duration().unwrap()).abs() < f64::EPSILON);
    assert_eq!(mkv.info().date_utc().unwrap(), 328711520000000000);

    assert_eq!(mkv.tracks().len(), 2);

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    // Timescale is "100000"
    mkv.seek(1800).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 3410);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test3_mkv() {
    let file = File::open("tests/data/test3.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().version(), None);
    assert_eq!(mkv.ebml_header().read_version(), None);
    assert_eq!(mkv.ebml_header().doc_type(), "matroska");
    assert_eq!(mkv.ebml_header().doc_type_version(), 2);
    assert_eq!(mkv.ebml_header().doc_type_read_version(), 2);
    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(1000000).unwrap()
    );
    assert!((49064.0 - mkv.info().duration().unwrap()).abs() < f64::EPSILON);
    assert_eq!(mkv.info().date_utc().unwrap(), 304119805000000000);

    assert_eq!(mkv.tracks().len(), 2);

    assert_eq!(mkv.tracks()[0].content_encodings().unwrap().len(), 1);
    assert_eq!(mkv.tracks()[1].content_encodings().unwrap().len(), 1);

    assert!(matches!(
        mkv.tracks()[0].content_encodings().unwrap()[0].encoding(),
        ContentEncodingValue::Compression(_)
    ));
    assert!(matches!(
        mkv.tracks()[1].content_encodings().unwrap()[0].encoding(),
        ContentEncodingValue::Compression(_)
    ));

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 8);

    mkv.seek(450).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 500);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test4_mkv() {
    let file = File::open("tests/data/test4.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().version(), None);
    assert_eq!(mkv.ebml_header().read_version(), None);
    assert_eq!(mkv.ebml_header().doc_type(), "matroska");
    assert_eq!(mkv.ebml_header().doc_type_version(), 1);
    assert_eq!(mkv.ebml_header().doc_type_read_version(), 1);
    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(1000000).unwrap()
    );
    assert_eq!(mkv.info().date_utc().unwrap(), 304072935000000000);

    assert_eq!(mkv.tracks().len(), 2);

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    // We are seeking in a file based of a live stream. So the first timestamp is "12345".
    assert_eq!(frame.timestamp, 12345);

    mkv.seek(50000).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 50011);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test5_mkv() {
    let file = File::open("tests/data/test5.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().version(), Some(1));
    assert_eq!(mkv.ebml_header().read_version(), Some(1));
    assert_eq!(mkv.ebml_header().doc_type(), "matroska");
    assert_eq!(mkv.ebml_header().doc_type_version(), 2);
    assert_eq!(mkv.ebml_header().doc_type_read_version(), 2);
    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(1000000).unwrap()
    );
    assert!((46665.0 - mkv.info().duration().unwrap()).abs() < f64::EPSILON);
    assert_eq!(mkv.info().date_utc().unwrap(), 304106803000000000);

    assert_eq!(mkv.tracks().len(), 11);
    assert_eq!(
        mkv.tracks()
            .iter()
            .filter(|t| t.track_type() == TrackType::Audio)
            .count(),
        2
    );
    assert_eq!(
        mkv.tracks()
            .iter()
            .filter(|t| t.track_type() == TrackType::Subtitle)
            .count(),
        8
    );

    let audio_tracks: Vec<TrackEntry> = mkv
        .tracks()
        .iter()
        .filter(|t| t.track_type() == TrackType::Audio)
        .cloned()
        .collect();

    assert!((48000.0 - audio_tracks[0].audio().unwrap().sampling_frequency()).abs() < f64::EPSILON);
    assert_eq!(audio_tracks[0].audio().unwrap().channels().get(), 2);

    assert!((22050.0 - audio_tracks[1].audio().unwrap().sampling_frequency()).abs() < f64::EPSILON);
    assert!(
        (44100.0
            - audio_tracks[1]
                .audio()
                .unwrap()
                .output_sampling_frequency()
                .unwrap())
        .abs()
            < f64::EPSILON
    );

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(2000).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 2000);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test6_mkv() {
    let file = File::open("tests/data/test6.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(1000000).unwrap()
    );
    assert!((87336.0 - mkv.info().duration().unwrap()).abs() < f64::EPSILON);
    assert_eq!(mkv.info().date_utc().unwrap(), 304101115000000000);

    assert_eq!(mkv.tracks().len(), 2);

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);

    mkv.seek(1000).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 1000);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test7_mkv() {
    let file = File::open("tests/data/test7.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().version(), None);
    assert_eq!(mkv.ebml_header().read_version(), None);
    assert_eq!(mkv.ebml_header().doc_type(), "matroska");
    assert_eq!(mkv.ebml_header().doc_type_version(), 2);
    assert_eq!(mkv.ebml_header().doc_type_read_version(), 2);
    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(1000000).unwrap()
    );
    assert!((37043.0 - mkv.info().duration().unwrap()).abs() < f64::EPSILON);
    assert_eq!(mkv.info().date_utc().unwrap(), 304102823000000000);

    assert_eq!(mkv.tracks().len(), 2);

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 8);

    mkv.seek(2000).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 2000);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn parse_test8_mkv() {
    let file = File::open("tests/data/test8.mkv").unwrap();
    let mut mkv = MatroskaFile::open(file).unwrap();

    assert_eq!(mkv.ebml_header().version(), None);
    assert_eq!(mkv.ebml_header().read_version(), None);
    assert_eq!(mkv.ebml_header().doc_type(), "matroska");
    assert_eq!(mkv.ebml_header().doc_type_version(), 2);
    assert_eq!(mkv.ebml_header().doc_type_read_version(), 2);
    assert_eq!(mkv.ebml_header().max_id_length(), 4);
    assert_eq!(mkv.ebml_header().max_size_length(), 8);

    assert_eq!(
        mkv.info().timestamp_scale(),
        NonZeroU64::new(1000000).unwrap()
    );
    assert!((47341.0 - mkv.info().duration().unwrap()).abs() < f64::EPSILON);
    assert_eq!(mkv.info().date_utc().unwrap(), 304104134000000000);

    assert_eq!(mkv.tracks().len(), 2);

    let mut frame = Frame::default();
    while mkv.next_frame(&mut frame).unwrap() {}

    mkv.seek(0).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 3);

    mkv.seek(750).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 750);

    mkv.seek(1_000_000).unwrap();
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

fn ebml_el(id: &[u8], body: &[u8]) -> Vec<u8> {
    assert!(body.len() < 127);
    let mut out = Vec::with_capacity(id.len() + 1 + body.len());
    out.extend_from_slice(id);
    out.push(0x80 | (body.len() as u8));
    out.extend_from_slice(body);
    out
}

/// The EBML header, the start of an unknown-size Segment and its Info.
fn file_start() -> Vec<u8> {
    let ebml_hdr = ebml_el(
        &[0x1A, 0x45, 0xDF, 0xA3],
        &[
            ebml_el(&[0x42, 0x82], b"matroska"),
            ebml_el(&[0x42, 0x87], &[4]),
            ebml_el(&[0x42, 0x85], &[2]),
        ]
        .concat(),
    );
    let info = ebml_el(
        &[0x15, 0x49, 0xA9, 0x66],
        &[
            ebml_el(&[0x2A, 0xD7, 0xB1], &[0x0F, 0x42, 0x40]),
            ebml_el(&[0x4D, 0x80], b"t"),
            ebml_el(&[0x57, 0x41], b"t"),
        ]
        .concat(),
    );
    let mut stream = ebml_hdr;
    stream.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0xFF]); // unknown-size Segment
    stream.extend(info);
    stream
}

/// The fields of a VP9 video track with the number 1.
fn video_track_fields() -> Vec<u8> {
    [
        ebml_el(&[0xD7], &[1]),
        ebml_el(&[0x73, 0xC5], &[1]),
        ebml_el(&[0x83], &[1]),
        ebml_el(&[0x86], b"V_VP9"),
    ]
    .concat()
}

fn block_group_file(cluster_children: &[Vec<u8>]) -> Vec<u8> {
    let track_entry = ebml_el(&[0xAE], &video_track_fields());
    let tracks = ebml_el(&[0x16, 0x54, 0xAE, 0x6B], &track_entry);

    let mut cluster_body = ebml_el(&[0xE7], &[0]);
    cluster_body.extend(cluster_children.concat());
    let cluster = ebml_el(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body);

    let mut stream = file_start();
    stream.extend([tracks, cluster].concat());
    stream
}

/// A Xiph laced block that holds two frames of one byte each.
fn laced_block(timestamp: u8, first: u8, second: u8) -> Vec<u8> {
    ebml_el(
        &[0xA1],
        &[0x81, 0x00, timestamp, 0x02, 0x01, 0x01, first, second],
    )
}

fn read_frames(stream: Vec<u8>) -> Vec<(u64, Option<bool>, Vec<u8>)> {
    let mut mkv = MatroskaFile::open(Cursor::new(stream)).unwrap();
    let mut frame = Frame::default();
    let mut frames = Vec::new();
    while mkv.next_frame(&mut frame).unwrap() {
        frames.push((frame.timestamp, frame.is_keyframe, frame.data.clone()));
    }
    frames
}

#[test]
pub fn block_group_populates_is_keyframe_and_preserves_after_seek() {
    // BlockGroup #1: BlockDuration (33) before Block, no ReferenceBlock -> keyframe
    let bg_key = ebml_el(
        &[0xA0],
        &[
            ebml_el(&[0x9B], &[33]),
            ebml_el(&[0xA1], &[0x81, 0x00, 0x00, 0x00, 0xAA]),
        ]
        .concat(),
    );
    // BlockGroup #2: Block + ReferenceBlock (-33 = 0xDF) -> interframe
    let bg_inter = ebml_el(
        &[0xA0],
        &[
            ebml_el(&[0xA1], &[0x81, 0x00, 0x21, 0x00, 0xBB]),
            ebml_el(&[0xFB], &[0xDF]),
        ]
        .concat(),
    );
    let stream = block_group_file(&[bg_key, bg_inter]);

    let mut mkv = MatroskaFile::open(Cursor::new(stream)).unwrap();
    let mut frame = Frame::default();

    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0);
    assert_eq!(frame.is_keyframe, Some(true));
    assert_eq!(frame.duration, Some(33));

    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 33);
    assert_eq!(frame.is_keyframe, Some(false));

    // Verify seek() rewinds to the enclosing BlockGroup so ReferenceBlock is still read
    mkv.seek(33).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 33);
    assert_eq!(frame.is_keyframe, Some(false));
}

#[test]
pub fn laced_block_group_reads_trailing_siblings() {
    let inter = ebml_el(
        &[0xA0],
        &[
            laced_block(0, 0xA1, 0xA2),
            ebml_el(&[0xFB], &[0xDF]),
            ebml_el(&[0x9B], &[40]),
        ]
        .concat(),
    );
    let key = ebml_el(
        &[0xA0],
        &[ebml_el(&[0x9B], &[20]), laced_block(40, 0xB1, 0xB2)].concat(),
    );
    let simple = ebml_el(&[0xA3], &[0x81, 0x00, 80, 0x80, 0xCC]);

    assert_eq!(
        read_frames(block_group_file(&[inter, key, simple])),
        vec![
            (0, Some(false), vec![0xA1]),
            (0, Some(false), vec![0xA2]),
            (40, Some(true), vec![0xB1]),
            (40, Some(true), vec![0xB2]),
            (80, Some(true), vec![0xCC]),
        ]
    );
}

#[test]
pub fn unknown_size_block_group_elements_return_an_error() {
    // A laced block of unknown size inside a block group.
    let mut block = vec![0xA1, 0xFF, 0x81, 0x00, 0x00, 0x02, 0x01, 0x01, 0xA1, 0xA2];
    block.extend_from_slice(&[0; 8]);
    let stream = block_group_file(&[ebml_el(&[0xA0], &block)]);
    let mut mkv = MatroskaFile::open(Cursor::new(stream)).unwrap();
    let mut frame = Frame::default();
    assert!(mkv.next_frame(&mut frame).is_err());

    // A block group of unknown size.
    let mut group = vec![0xA0, 0xFF];
    group.extend(ebml_el(&[0xA1], &[0x81, 0x00, 0x00, 0x00, 0xDD]));
    let stream = block_group_file(&[group]);

    let mut mkv = MatroskaFile::open(Cursor::new(stream.clone())).unwrap();
    assert!(mkv.next_frame(&mut frame).is_err());

    let mut mkv = MatroskaFile::open(Cursor::new(stream)).unwrap();
    assert!(mkv.seek(0).is_err());
}

#[test]
pub fn laced_block_group_truncated_in_trailing_siblings() {
    let group = ebml_el(
        &[0xA0],
        &[
            laced_block(0, 0xA1, 0xA2),
            ebml_el(&[0xFB], &[0xDF]),
            ebml_el(&[0x9B], &[40]),
        ]
        .concat(),
    );
    let stream = block_group_file(&[group]);

    for cut in 1..6 {
        let frames = read_frames(stream[..stream.len() - cut].to_vec());
        let data: Vec<_> = frames.into_iter().map(|frame| frame.2).collect();
        assert_eq!(data, vec![vec![0xA1], vec![0xA2]], "cut={cut}");
    }
}

#[test]
pub fn laced_block_overruns_block_group() {
    // The group declares 4 bytes, the laced block inside is 10 bytes long.
    let mut group = vec![0xA0, 0x84];
    group.extend(laced_block(0, 0xA1, 0xA2));
    let simple = ebml_el(&[0xA3], &[0x81, 0x00, 80, 0x80, 0xCC]);

    let frames = read_frames(block_group_file(&[group, simple]));
    let data: Vec<_> = frames.into_iter().map(|frame| frame.2).collect();
    assert_eq!(data, vec![vec![0xA1], vec![0xA2], vec![0xCC]]);
}

#[test]
pub fn block_group_without_block_yields_no_frame() {
    let group = ebml_el(&[0xA0], &ebml_el(&[0xA1], &[0x81, 0x00, 0x00, 0x00, 0xDD]));
    let empty = ebml_el(&[0xA0], &ebml_el(&[0xFB], &[0xDF]));

    let frames = read_frames(block_group_file(&[group, empty]));
    assert_eq!(frames, vec![(0, Some(true), vec![0xDD])]);
}

/// A stream of `head`, then `gap` bytes that are never stored, then `tail`.
/// Reading from the gap returns an error.
struct Sparse {
    head: Vec<u8>,
    gap: u64,
    tail: Vec<u8>,
    pos: u64,
}

impl Sparse {
    fn len(&self) -> u64 {
        self.head.len() as u64 + self.gap + self.tail.len() as u64
    }
}

impl std::io::Read for Sparse {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let head = self.head.len() as u64;
        let tail_start = head + self.gap;
        let n = if self.pos < head {
            let src = &self.head[self.pos as usize..];
            let n = src.len().min(buf.len());
            buf[..n].copy_from_slice(&src[..n]);
            n
        } else if self.pos < tail_start {
            return Err(std::io::Error::other("read from the gap"));
        } else if self.pos < self.len() {
            let src = &self.tail[(self.pos - tail_start) as usize..];
            let n = src.len().min(buf.len());
            buf[..n].copy_from_slice(&src[..n]);
            n
        } else {
            0
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl std::io::Seek for Sparse {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        let target = match pos {
            std::io::SeekFrom::Start(p) => Some(p),
            std::io::SeekFrom::End(d) => self.len().checked_add_signed(d),
            std::io::SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = target.ok_or_else(|| std::io::Error::other("seek before the start"))?;
        Ok(self.pos)
    }
}

/// The size of the huge frame or string: 6 GiB.
const HUGE_FRAME: u64 = 6 << 30;

/// A file whose second cluster holds a SimpleBlock of [`HUGE_FRAME`] bytes
/// (only its header is stored), followed by a SimpleBlock of one byte.
fn huge_frame_file() -> Sparse {
    huge_element_file(&[0xA3], &[0x81, 0x00, 0x00, 0x80])
}

/// A file whose second cluster holds an element with the given ID, followed by a
/// SimpleBlock of one byte. The data of the element is `start` and then
/// [`HUGE_FRAME`] bytes that are not stored.
fn huge_element_file(id: &[u8], start: &[u8]) -> Sparse {
    let small = ebml_el(&[0xA3], &[0x81, 0x00, 0x00, 0x80, 0xAA]);
    let mut head = block_group_file(&[small]);
    // An unknown-size cluster.
    head.extend_from_slice(&[
        0x1F, 0x43, 0xB6, 0x75, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]);
    head.extend(ebml_el(&[0xE7], &[0x10]));
    // The element has an 8-byte size.
    head.extend_from_slice(id);
    head.push(0x01);
    head.extend_from_slice(&(start.len() as u64 + HUGE_FRAME).to_be_bytes()[1..]);
    head.extend_from_slice(start);
    let tail = ebml_el(&[0xA3], &[0x81, 0x00, 0x01, 0x00, 0xBB]);
    Sparse {
        head,
        gap: HUGE_FRAME,
        tail,
        pos: 0,
    }
}

#[test]
pub fn max_frame_size_refuses_a_huge_frame_without_reading_it() {
    let mut mkv = MatroskaFile::open(huge_frame_file()).unwrap();
    assert_eq!(mkv.max_frame_size(), None);
    mkv.set_max_frame_size(Some(1 << 20));
    assert_eq!(mkv.max_frame_size(), Some(1 << 20));
    let mut frame = Frame::default();

    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.data, vec![0xAA]);

    match mkv.next_frame(&mut frame) {
        Err(DemuxError::FrameTooLarge { size, max }) => {
            assert_eq!(size, HUGE_FRAME);
            assert_eq!(max, 1 << 20);
        }
        other => panic!("expected FrameTooLarge, got {other:?}"),
    }
    // The refused frame's header is filled in, its data is not.
    assert_eq!(frame.track, 1);
    assert_eq!(frame.timestamp, 0x10);
    assert!(frame.data.is_empty());
    assert!(frame.data.capacity() < 1 << 20);

    // Demuxing goes on with the next frame.
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0x11);
    assert_eq!(frame.is_keyframe, Some(false));
    assert_eq!(frame.data, vec![0xBB]);
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn next_frame_header_skips_the_data() {
    let mut mkv = MatroskaFile::open(huge_frame_file()).unwrap();
    let mut frame = Frame::default();
    let mut headers = Vec::new();
    while let Some(size) = mkv.next_frame_header(&mut frame).unwrap() {
        assert!(frame.data.is_empty());
        headers.push((frame.timestamp, frame.is_keyframe, size));
    }
    assert_eq!(
        headers,
        vec![
            (0, Some(true), 1),
            (0x10, Some(true), HUGE_FRAME),
            (0x11, Some(false), 1),
        ]
    );
}

#[test]
pub fn next_frame_header_matches_next_frame() {
    for path in [
        "tests/data/simple.mkv",
        "tests/data/hdr.mkv",
        "tests/data/subtitles.mkv",
    ] {
        let mut full = MatroskaFile::open(File::open(path).unwrap()).unwrap();
        let mut headers = MatroskaFile::open(File::open(path).unwrap()).unwrap();
        let (mut a, mut b) = (Frame::default(), Frame::default());
        loop {
            let read = full.next_frame(&mut a).unwrap();
            let size = headers.next_frame_header(&mut b).unwrap();
            assert_eq!(read, size.is_some(), "{path}");
            if !read {
                break;
            }
            assert_eq!(size, Some(a.data.len() as u64), "{path}");
            assert!(b.data.is_empty());
            assert_eq!(
                (
                    a.track,
                    a.timestamp,
                    a.is_keyframe,
                    a.is_invisible,
                    a.duration
                ),
                (
                    b.track,
                    b.timestamp,
                    b.is_keyframe,
                    b.is_invisible,
                    b.duration
                ),
                "{path}"
            );
        }
    }
}

#[test]
pub fn laced_frames_over_the_limit_are_skipped_one_by_one() {
    let group = ebml_el(
        &[0xA0],
        &[laced_block(0, 0xA1, 0xA2), ebml_el(&[0xFB], &[0xDF])].concat(),
    );
    let simple = ebml_el(&[0xA3], &[0x81, 0x00, 80, 0x80, 0xCC, 0xCD]);
    let mut mkv = MatroskaFile::open(Cursor::new(block_group_file(&[group, simple]))).unwrap();
    mkv.set_max_frame_size(Some(1));
    let mut frame = Frame::default();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.data, vec![0xA1]);
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.data, vec![0xA2]);
    assert!(matches!(
        mkv.next_frame(&mut frame),
        Err(DemuxError::FrameTooLarge { size: 2, max: 1 })
    ));
    assert_eq!(frame.timestamp, 80);
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn refused_block_group_frame_keeps_its_metadata() {
    let group = ebml_el(
        &[0xA0],
        &[
            ebml_el(&[0xA1], &[0x81, 0x00, 0x00, 0x00, 0xA1, 0xA2]),
            ebml_el(&[0xFB], &[0xDF]),
            ebml_el(&[0x9B], &[40]),
        ]
        .concat(),
    );
    let simple = ebml_el(&[0xA3], &[0x81, 0x00, 80, 0x80, 0xCC]);
    let mut mkv = MatroskaFile::open(Cursor::new(block_group_file(&[group, simple]))).unwrap();
    mkv.set_max_frame_size(Some(1));
    let mut frame = Frame::default();

    assert!(matches!(
        mkv.next_frame(&mut frame),
        Err(DemuxError::FrameTooLarge { size: 2, max: 1 })
    ));
    assert_eq!(frame.timestamp, 0);
    assert_eq!(frame.is_keyframe, Some(false));
    assert_eq!(frame.duration, Some(40));
    assert!(frame.data.is_empty());

    // The duration of the group applies to the refused frame only.
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 80);
    assert_eq!(frame.is_keyframe, Some(true));
    assert_eq!(frame.duration, None);
    assert_eq!(frame.data, vec![0xCC]);
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn refused_laced_frame_keeps_the_metadata_of_its_block_group() {
    // A Xiph laced block that holds a frame of two bytes and a frame of one byte.
    let block = ebml_el(
        &[0xA1],
        &[0x81, 0x00, 0x00, 0x02, 0x01, 0x02, 0xA1, 0xA2, 0xB1],
    );
    let group = ebml_el(
        &[0xA0],
        &[block, ebml_el(&[0xFB], &[0xDF]), ebml_el(&[0x9B], &[40])].concat(),
    );
    let simple = ebml_el(&[0xA3], &[0x81, 0x00, 80, 0x80, 0xCC]);
    let mut mkv = MatroskaFile::open(Cursor::new(block_group_file(&[group, simple]))).unwrap();
    mkv.set_max_frame_size(Some(1));
    let mut frame = Frame::default();

    assert!(matches!(
        mkv.next_frame(&mut frame),
        Err(DemuxError::FrameTooLarge { size: 2, max: 1 })
    ));
    assert_eq!(frame.is_keyframe, Some(false));

    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.is_keyframe, Some(false));
    assert_eq!(frame.data, vec![0xB1]);

    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 80);
    assert_eq!(frame.duration, None);
    assert_eq!(frame.data, vec![0xCC]);
    assert!(!mkv.next_frame(&mut frame).unwrap());
}

#[test]
pub fn huge_string_in_a_cluster_is_skipped() {
    // A MuxingApp element inside the cluster.
    let file = || huge_element_file(&[0x4D, 0x80], &[]);
    let mut frame = Frame::default();

    let mut mkv = MatroskaFile::open(file()).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.data, vec![0xAA]);
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0x11);
    assert_eq!(frame.data, vec![0xBB]);
    assert!(!mkv.next_frame(&mut frame).unwrap());

    let mut mkv = MatroskaFile::open(file()).unwrap();
    mkv.seek(0x11).unwrap();
    assert!(mkv.next_frame(&mut frame).unwrap());
    assert_eq!(frame.timestamp, 0x11);
    assert_eq!(frame.data, vec![0xBB]);
}

/// The header of an element with an 8-byte size, so that it can declare any size.
fn ebml_el_header(id: &[u8], size: u64) -> Vec<u8> {
    let mut out = id.to_vec();
    out.push(0x01);
    out.extend_from_slice(&size.to_be_bytes()[1..]);
    out
}

/// A file with a video track that also holds an element with the given ID,
/// followed by a cluster with a SimpleBlock of one byte. The data of the
/// element is `start` and then `gap` bytes that are not stored.
fn track_element_file(id: &[u8], start: &[u8], gap: u64) -> Sparse {
    let mut fields = video_track_fields();
    fields.extend(ebml_el_header(id, start.len() as u64 + gap));
    fields.extend_from_slice(start);
    let entry_size = fields.len() as u64 + gap;
    let mut track_entry = ebml_el_header(&[0xAE], entry_size);
    track_entry.extend(fields);
    let tracks_size = track_entry.len() as u64 + gap;

    let mut head = file_start();
    head.extend(ebml_el_header(&[0x16, 0x54, 0xAE, 0x6B], tracks_size));
    head.extend(track_entry);
    let cluster_body = [
        ebml_el(&[0xE7], &[0]),
        ebml_el(&[0xA3], &[0x81, 0x00, 0x00, 0x80, 0xAA]),
    ]
    .concat();
    Sparse {
        head,
        gap,
        tail: ebml_el(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body),
        pos: 0,
    }
}

fn open_with_max_element_size(
    file: Sparse,
    max: Option<u64>,
) -> Result<MatroskaFile<Sparse>, DemuxError> {
    let mut options = OpenOptions::default();
    options.max_element_size = max;
    MatroskaFile::open_with(file, options)
}

#[test]
pub fn max_element_size_refuses_huge_codec_private_without_reading_it() {
    // The Sparse stream fails when the gap is read, so the data is never read.
    let file = track_element_file(&[0x63, 0xA2], &[], HUGE_FRAME);
    match open_with_max_element_size(file, Some(16 << 20)) {
        Err(DemuxError::ElementTooLarge { size, max }) => {
            assert_eq!(size, HUGE_FRAME);
            assert_eq!(max, 16 << 20);
        }
        other => panic!("expected ElementTooLarge, got {:?}", other.err()),
    }
}

#[test]
pub fn max_element_size_refuses_huge_string_without_reading_it() {
    // A track Name.
    let file = track_element_file(&[0x53, 0x6E], &[], HUGE_FRAME);
    match open_with_max_element_size(file, Some(16 << 20)) {
        Err(DemuxError::ElementTooLarge { size, max }) => {
            assert_eq!(size, HUGE_FRAME);
            assert_eq!(max, 16 << 20);
        }
        other => panic!("expected ElementTooLarge, got {:?}", other.err()),
    }
}

#[test]
pub fn elements_up_to_max_element_size_are_read() {
    let codec_private: Vec<u8> = (0..200).map(|i| i as u8).collect();
    let name = "n".repeat(200);
    let codec_private_file = || track_element_file(&[0x63, 0xA2], &codec_private, 0);
    let name_file = || track_element_file(&[0x53, 0x6E], name.as_bytes(), 0);

    for max in [None, Some(200)] {
        let mut mkv = open_with_max_element_size(codec_private_file(), max).unwrap();
        assert_eq!(mkv.tracks()[0].codec_private(), Some(&codec_private[..]));
        let mut frame = Frame::default();
        assert!(mkv.next_frame(&mut frame).unwrap());
        assert_eq!(frame.data, vec![0xAA]);

        let mkv = open_with_max_element_size(name_file(), max).unwrap();
        assert_eq!(mkv.tracks()[0].name(), Some(name.as_str()));
    }

    assert!(matches!(
        open_with_max_element_size(codec_private_file(), Some(199)),
        Err(DemuxError::ElementTooLarge {
            size: 200,
            max: 199
        })
    ));
    assert!(matches!(
        open_with_max_element_size(name_file(), Some(199)),
        Err(DemuxError::ElementTooLarge {
            size: 200,
            max: 199
        })
    ));
}

#[test]
pub fn open_uses_no_element_size_limit() {
    let codec_private = vec![0xCC; 200];
    let mkv = MatroskaFile::open(track_element_file(&[0x63, 0xA2], &codec_private, 0)).unwrap();
    assert_eq!(mkv.tracks()[0].codec_private(), Some(&codec_private[..]));
    assert_eq!(OpenOptions::default().max_element_size, None);
}

#[test]
pub fn max_element_size_accepts_the_test_files() {
    for path in [
        "tests/data/simple.mkv",
        "tests/data/hdr.mkv",
        "tests/data/subtitles.mkv",
        "tests/data/subtitles_pgs.mkv",
        "tests/data/subtitles_vobsub.mkv",
        "tests/data/multi_seekhead.mkv",
    ] {
        let mut options = OpenOptions::default();
        options.max_element_size = Some(64 << 10);
        let limited = MatroskaFile::open_with(File::open(path).unwrap(), options).unwrap();
        let unlimited = MatroskaFile::open(File::open(path).unwrap()).unwrap();
        assert_eq!(
            format!(
                "{:?}",
                (limited.tracks(), limited.chapters(), limited.tags())
            ),
            format!(
                "{:?}",
                (unlimited.tracks(), unlimited.chapters(), unlimited.tags())
            ),
            "{path}"
        );
    }
}
