//! MPNowPlayingInfoCenter and MPRemoteCommandCenter, on macOS and iOS.
//! All of it runs on the main thread, where the OS expects it

use std::{cell::RefCell, ptr::NonNull};

use block2::RcBlock;
use bytes::Bytes;
use dispatch2::DispatchQueue;
use objc2::{
    AnyThread, Encode, Encoding, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSData, NSMutableDictionary, NSNumber, NSString};
use objc2_media_player::{
    MPChangePlaybackPositionCommandEvent, MPMediaItemArtwork, MPMediaItemPropertyAlbumTitle,
    MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyPlaybackDuration,
    MPMediaItemPropertyTitle, MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand,
    MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};

use super::{Commands, MediaControls, NowPlaying};
use crate::PlayerCommand;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

/// Owned, to send to the main thread
struct Shown {
    title: String,
    artist: String,
    album: String,
    artwork: Option<Bytes>,
    duration: Option<f64>,
    position: f64,
    playing: bool,
    moving: bool,
}

/// Only touched on the main thread
#[derive(Default)]
struct Main {
    /// Handler tokens, to remove them again
    targets: Vec<(Retained<MPRemoteCommand>, Retained<AnyObject>)>,
    /// The last cover, decoded once per song
    artwork: Option<(Bytes, Retained<MPMediaItemArtwork>)>,
    /// What was last shown
    #[cfg(target_os = "ios")]
    playing: bool,
    /// An interruption paused us, play again once it ends
    #[cfg(target_os = "ios")]
    resume: bool,
    #[cfg(target_os = "ios")]
    interruptions:
        Option<Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>>,
}

thread_local! {
    static MAIN: RefCell<Main> = RefCell::default();
}

fn on_main(work: impl FnOnce(&mut Main) + Send + 'static) {
    DispatchQueue::main().exec_async(move || MAIN.with(|main| work(&mut main.borrow_mut())));
}

pub(super) struct Apple;

impl Apple {
    pub fn new(commands: Commands) -> Self {
        on_main(move |main| main.register(commands));
        Self
    }
}

impl Drop for Apple {
    fn drop(&mut self) {
        on_main(|main| {
            for (command, target) in main.targets.drain(..) {
                unsafe { command.removeTarget(Some(&target)) };
            }
            #[cfg(target_os = "ios")]
            if let Some(observer) = main.interruptions.take() {
                unsafe {
                    objc2_foundation::NSNotificationCenter::defaultCenter()
                        .removeObserver(observer.as_ref())
                };
            }
            main.show(None);
        });
    }
}

impl MediaControls for Apple {
    fn update(&mut self, now: Option<&NowPlaying>) {
        let shown = now.map(|now| Shown {
            title: now.item.title.clone(),
            artist: now.item.artist.clone(),
            album: now.item.album.clone(),
            artwork: now.artwork.cloned(),
            duration: now.duration,
            position: now.position,
            playing: now.playing,
            moving: now.moving,
        });
        on_main(move |main| main.show(shown));
    }
}

/// Calls, Siri and alarms stop the audio. Pause for them, like any player,
/// and play again after if iOS says to
#[cfg(target_os = "ios")]
fn watch_interruptions(
    commands: Commands,
) -> Option<Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>> {
    use objc2_avf_audio::{
        AVAudioSessionInterruptionNotification, AVAudioSessionInterruptionOptionKey,
        AVAudioSessionInterruptionOptions, AVAudioSessionInterruptionType,
        AVAudioSessionInterruptionTypeKey,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSNumber};

    let number = |notification: &NSNotification, key: Option<&NSString>| {
        let value = notification.userInfo()?.objectForKey(key?)?;
        Some(value.downcast::<NSNumber>().ok()?.unsignedIntegerValue())
    };
    let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
        let notification = unsafe { notification.as_ref() };
        let Some(kind) = number(notification, unsafe { AVAudioSessionInterruptionTypeKey }) else {
            return;
        };
        let began = AVAudioSessionInterruptionType(kind) == AVAudioSessionInterruptionType::Began;
        let options = AVAudioSessionInterruptionOptions(
            number(notification, unsafe { AVAudioSessionInterruptionOptionKey }).unwrap_or(0),
        );
        let should_resume = options.contains(AVAudioSessionInterruptionOptions::ShouldResume);
        let commands = commands.clone();
        // Posted on any thread
        on_main(move |main| {
            let command = if began {
                main.resume = main.playing;
                tracing::info!("audio interrupted");
                PlayerCommand::Pause
            } else if std::mem::take(&mut main.resume) && should_resume {
                tracing::info!("audio interruption ended, playing again");
                PlayerCommand::Play
            } else {
                return;
            };
            if let Some(commands) = commands.upgrade() {
                commands.send(command).ok();
            }
        });
    });
    let name = unsafe { AVAudioSessionInterruptionNotification }?;
    Some(unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(name),
            None,
            None,
            &block,
        )
    })
}

impl Main {
    fn register(&mut self, commands: Commands) {
        #[cfg(target_os = "ios")]
        {
            self.interruptions = watch_interruptions(commands.clone());
        }
        let center = unsafe { MPRemoteCommandCenter::sharedCommandCenter() };
        let mut on = |command: Retained<MPRemoteCommand>,
                      to: fn(&MPRemoteCommandEvent) -> PlayerCommand| {
            let commands = commands.clone();
            let handler = RcBlock::new(move |event: NonNull<MPRemoteCommandEvent>| match commands
                .upgrade()
            {
                Some(commands) => {
                    commands.send(to(unsafe { event.as_ref() })).ok();
                    MPRemoteCommandHandlerStatus::Success
                }
                None => MPRemoteCommandHandlerStatus::CommandFailed,
            });
            unsafe { command.setEnabled(true) };
            let target = unsafe { command.addTargetWithHandler(&handler) };
            self.targets.push((command, target));
        };
        unsafe {
            on(center.playCommand(), |_| PlayerCommand::Play);
            on(center.pauseCommand(), |_| PlayerCommand::Pause);
            on(center.togglePlayPauseCommand(), |_| PlayerCommand::Toggle);
            on(center.nextTrackCommand(), |_| PlayerCommand::Next);
            on(center.previousTrackCommand(), |_| PlayerCommand::Prev);
            on(
                Retained::into_super(center.changePlaybackPositionCommand()),
                |event| match event.downcast_ref::<MPChangePlaybackPositionCommandEvent>() {
                    Some(event) => PlayerCommand::Seek {
                        seconds: event.positionTime(),
                    },
                    None => PlayerCommand::Play,
                },
            );
        }
    }

    fn show(&mut self, shown: Option<Shown>) {
        #[cfg(target_os = "ios")]
        {
            self.playing = shown.as_ref().is_some_and(|s| s.playing);
        }
        let center = unsafe { MPNowPlayingInfoCenter::defaultCenter() };
        let Some(shown) = shown else {
            unsafe {
                center.setNowPlayingInfo(None);
                center.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
            }
            return;
        };
        let info = NSMutableDictionary::<NSString, AnyObject>::new();
        let text = |key: &NSString, value: &str| {
            if !value.is_empty() {
                info.insert(key, &NSString::from_str(value));
            }
        };
        let number = |key: &NSString, value: f64| info.insert(key, &NSNumber::new_f64(value));
        let artwork = shown.artwork.as_ref().and_then(|bytes| self.artwork(bytes));
        unsafe {
            text(MPMediaItemPropertyTitle, &shown.title);
            text(MPMediaItemPropertyArtist, &shown.artist);
            text(MPMediaItemPropertyAlbumTitle, &shown.album);
            if let Some(duration) = shown.duration {
                number(MPMediaItemPropertyPlaybackDuration, duration);
            }
            number(MPNowPlayingInfoPropertyElapsedPlaybackTime, shown.position);
            number(
                MPNowPlayingInfoPropertyPlaybackRate,
                if shown.moving { 1.0 } else { 0.0 },
            );
            if let Some(artwork) = artwork {
                info.insert(MPMediaItemPropertyArtwork, &artwork);
            }
            center.setNowPlayingInfo(Some(&info));
            center.setPlaybackState(if shown.playing {
                MPNowPlayingPlaybackState::Playing
            } else {
                MPNowPlayingPlaybackState::Paused
            });
        }
    }

    fn artwork(&mut self, bytes: &Bytes) -> Option<Retained<MPMediaItemArtwork>> {
        if let Some((last, artwork)) = &self.artwork
            && last.as_ptr() == bytes.as_ptr()
        {
            return Some(artwork.clone());
        }
        let artwork = artwork(bytes);
        if artwork.is_none() {
            tracing::debug!("couldn't decode the artwork");
        }
        self.artwork = artwork.clone().map(|a| (bytes.clone(), a));
        artwork
    }
}

/// An image from the bytes, NSImage on macOS and UIImage on iOS
fn artwork(bytes: &[u8]) -> Option<Retained<MPMediaItemArtwork>> {
    let class = AnyClass::get(if cfg!(target_os = "macos") {
        c"NSImage"
    } else {
        c"UIImage"
    })?;
    let data = NSData::with_bytes(bytes);
    let image: Option<Retained<AnyObject>> = unsafe {
        let allocated: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![allocated, initWithData: &*data]
    };
    let image = image?;
    let size = CGSize {
        width: 700.0,
        height: 700.0,
    };
    // The OS asks for sizes, the one image scales
    let handler = RcBlock::new(move |_: CGSize| -> NonNull<AnyObject> { NonNull::from(&*image) });
    unsafe {
        let allocated = MPMediaItemArtwork::alloc();
        Some(msg_send![allocated, initWithBoundsSize: size, requestHandler: &*handler])
    }
}
