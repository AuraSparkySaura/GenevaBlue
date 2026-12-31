use super::*;
use std::ptr::{null, null_mut};

#[test]
fn audio_block_bounds_tickets_and_stream_reuse() {
    let mut memory = vec![0u8; 65536];
    let mut dsp = null_mut();
    for (size, streams, channels) in [(65535, 1, 2), (65536, 257, 2), (65536, 1, 3)] {
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                memory.as_mut_ptr().cast(),
                size,
                1,
                streams,
                channels,
                &mut dsp
            ),
            E_INVALIDARG
        );
        assert!(dsp.is_null());
    }
    assert_eq!(
        XDspConnectWithMaximumStreamLimit(memory.as_mut_ptr().cast(), 65536, 1, 1, 2, &mut dsp),
        S_OK
    );
    for (channels, frames, ok) in [
        (1, 511, false),
        (2, 512, true),
        (1, 1024, true),
        (1, 2048, false),
        (3, 512, false),
    ] {
        let desc = StreamDesc {
            kind: 1,
            options: 0,
            frames,
            channels,
            ir_floats: 0,
            ir: null(),
        };
        let mut stream = null_mut();
        let mut status = null();
        let result = XDspActivate(dsp, &desc, &mut status, &mut stream);
        if !ok {
            assert_eq!(result, E_INVALIDARG);
            assert!(stream.is_null() && status.is_null());
            continue;
        }
        assert_eq!(result, S_OK);
        assert!(!stream.is_null() && !status.is_null());
        let mut other = null_mut();
        let mut status2 = null();
        assert_eq!(
            XDspActivate(dsp, &desc, &mut status2, &mut other),
            E_OUTOFMEMORY
        );
        let n = (frames * channels) as usize;
        let input = vec![1.0; n];
        let mut output = vec![42.0; n + 2];
        let mut ticket = 0;
        for expected in 1..=16 {
            output.fill(42.0);
            let cmd = Command {
                gains: [1.0, 1.0],
                input: input.as_ptr(),
                output: output[1..].as_mut_ptr(),
                reserved: 0,
            };
            assert_eq!(XDspSubmitCommand(stream, &cmd, &mut ticket), S_OK);
            assert_eq!(ticket, expected);
            // SAFETY: this thread owns the active stream and observes it after synchronous submission.
            let s = unsafe { &*status };
            assert_eq!((s.submitted, s.completed, s.result), (ticket, ticket, S_OK));
            assert_eq!((output[0], output[n + 1]), (42.0, 42.0));
            // Characterizes the current silent return. A real transform must change this fixture.
            assert!(output[1..=n].iter().all(|&sample| sample == 0.0));
        }
        assert_eq!(XDspDeactivate(stream), S_OK);
    }
    assert_eq!(XDspDisconnect(dsp), S_OK);
}
