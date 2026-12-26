//! The virtual mic PipeWire node: an output stream with media.class=Audio/Source,
//! which apps see as a regular microphone. It disappears when the process exits.
use crate::audio::{ErrSlot, Player};
use crate::denoise::RATE;
use pipewire as pw;
use pw::{properties::properties, spa};
use ringbuf::HeapCons;

/// `name` is what apps show, e.g. "Noise Cancelled Mic". Ends with an error in `error` when
/// PipeWire does, e.g. because it restarted.
pub fn spawn(cons: HeapCons<f32>, name: &'static str, error: ErrSlot) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let e = match run(cons, name, &tx) {
            Ok(()) => "PipeWire: connection lost".to_string(),
            Err(e) => format!("PipeWire: {e}"),
        };
        *error.lock().unwrap() = Some(e.clone());
        let _ = tx.send(Err(e));
    });
    rx.recv().unwrap_or(Err("PipeWire thread died".into()))
}

fn run(cons: HeapCons<f32>, name: &str, ready: &std::sync::mpsc::Sender<Result<(), String>>) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let main = mainloop.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _, _, _| {
            if id == pw::core::PW_ID_CORE {
                main.quit();
            }
        })
        .register();
    let stream = pw::stream::StreamBox::new(
        &core,
        name,
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CLASS => "Audio/Source",
            *pw::keys::NODE_NAME => name.to_lowercase().replace(' ', "_"),
            *pw::keys::NODE_DESCRIPTION => name,
            *pw::keys::AUDIO_CHANNELS => "1",
        },
    )?;

    let _listener = stream
        .add_local_listener_with_user_data((Player::new(cons), vec![0f32; 8192]))
        .process(|stream, (player, buf)| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let requested = buffer.requested() as usize;
            let data = &mut buffer.datas_mut()[0];
            let mut n = 0;
            if let Some(bytes) = data.data() {
                n = bytes.len() / 4;
                if requested > 0 {
                    n = n.min(requested); // fill only one graph cycle, or we'd drain the ring too fast
                }
                if buf.len() < n {
                    buf.resize(n, 0.0);
                }
                player.fill(&mut buf[..n], 1);
                for (b, s) in bytes.chunks_exact_mut(4).zip(&buf[..n]) {
                    b.copy_from_slice(&s.to_le_bytes());
                }
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = 4;
            *chunk.size_mut() = (n * 4) as _;
        })
        .register()?;

    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(1);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    let format: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: info.into(),
        }),
    )
    .unwrap()
    .0
    .into_inner();
    let mut params = [spa::pod::Pod::from_bytes(&format).unwrap()];

    stream.connect(
        spa::utils::Direction::Output,
        None,
        pw::stream::StreamFlags::MAP_BUFFERS | pw::stream::StreamFlags::RT_PROCESS,
        &mut params,
    )?;
    let _ = ready.send(Ok(()));
    mainloop.run();
    Ok(())
}
