# Rust Video Studio

Short clips with subtitles from long videos, and videos made from texts, photos and a computer voice, all on your own computer. One small Rust program with a web dashboard and sign-in.

![A draft for a phone video with its scenes: title, points, price and closing](/docs/video.jpg)

# Videos and clips

Inspired by [OpenShorts](https://github.com/mutonby/openshorts), [OpenMontage](https://github.com/OpenMontageInc/OpenMontage) and [HyperFrames](https://github.com/heygen-com/hyperframes), and written from scratch.

## What it does

- Cuts short clips out of a long video, like a talk, an interview or a lesson. It writes down what is said, suggests parts that begin and end with a whole sentence, and makes upright videos with subtitles that follow each word.
- Makes videos out of scenes: title, list, number, quote, photo, part of a long video, and a closing with your logo. There are drafts for offers, for a company, for houses and cars, and for tips.
- Shows a picture of each scene before the video is made.
- Speaks a text in English with 8 computer voices, and plays your music, which gets quieter when someone speaks.
- Upright for phones, wide for websites, or square. HD or Full HD, as an MP4 file that every phone and website can play.
- Lets an AI write the scenes from your facts or choose the best parts, if you want that. Everything else works without one.
- Does the rest on your own computer. No video is sent to anyone, and there are no watermarks.

## Set it up

1. Start the program in the fast way, with `cargo run --release`. Without `--release` it is many times slower.
2. Sign in as an admin and open **Video design**. Choose your colour, add your logo, and download what you need: 329 MB for writing down what is said, 345 MB for speaking.
3. Begin with a draft under **Videos**, or add a video under **Long videos**.
4. For the AI, set `ANTHROPIC_API_KEY` before you start the program.

```toml
[video]
keep_days = 0                  # videos are deleted after so many days, 0 keeps them
most_minutes = 180             # the longest video that clips can be cut from
most_megabytes = 2000          # the largest file
most_film_minutes = 10         # the longest video that is made
most_per_month = 50.0          # US dollars that the AI may cost for writing scenes and choosing parts
```

The videos, photos and music are in the folder `video` next to the data file. Back it up together with the data file.

It opens MP4, MOV, MKV and WebM files with H.264, H.265 or VP9 pictures. That covers phones, cameras, meetings and most downloads.

**Alerts** tell you when a video is ready.

Editors and admins make videos. Private ones are seen only by who made them.

## Before you publish

- Use only videos, photos and music that you may use, and ask the people in them.
- Check every number and promise that the AI wrote.
- Many platforms and countries want you to say when a voice or a video was made by a computer.

## For programs

Sign in first, like in the starter's guide.

| Address | What it does |
|---|---|
| `GET /api/videos` | Lists videos |
| `POST /api/videos` | Makes one: `{"name", "shape": "tall", "captions": true, "voice": "bf_emma", "make": true, "scenes": [{"kind": "title", "title", "text", "say", "seconds"}]}` |
| `GET /api/videos/{id}` | One of them. `percent` says how far it is |
| `POST /api/videos/{id}/make` | Makes it again after a change |
| `DELETE /api/videos/{id}` | Deletes it |
| `GET /videos/{id}/download` | The MP4 file |
| `GET /api/long-videos` | Lists long videos |
| `POST /api/long-videos` | Adds one from a form with `files`, and if you like `language` and `shared` |
| `GET /api/long-videos/{id}` | One of them, with what is said and the parts it suggests |
| `POST /api/long-videos/{id}/clips` | Makes a clip: `{"start": 30, "end": 55, "title", "shape": "tall", "across": 50, "whole": false, "captions": true, "closing": true}` |

The kinds of scenes are `title`, `points`, `number`, `quote`, `picture`, `video` (with `source`, `start` and `end`) and `closing`. The shapes are `tall`, `wide` and `square`.

## Know the limits

- It doesn't follow a face. You choose which side of the picture is kept, or show everything in front of a blurred background.
- The suggested parts are found by simple rules: whole sentences, questions, numbers and lively speech. They are a start, not a promise that people will watch.
- Texts and subtitles can be drawn in languages with Latin, Greek and Cyrillic letters. Arabic, Hindi or Chinese don't work yet.
- The voices speak English only.
- It doesn't make up pictures or film scenes with an AI, and it doesn't post videos by itself.
- Videos in AV1, and films with special HDR colours, may not open or may look pale. Save them as normal MP4 first.
- On our computer with 16 threads, a video of 18 seconds with a voice took 13 seconds, and a clip of 10 seconds took 3 to 8. A small server takes much longer. Plan 4 GB of free memory.
- It makes one video after the other.
- It was tried with one recording saved as H.264, H.265 and VP9, and played in Chrome. Send yourself a test video before you promise one to a client.

## Who made the parts

- The letters are [Noto Sans](https://github.com/notofonts/latin-greek-cyrillic), under the SIL Open Font License, which is next to them in `src/apps/video/fonts`.
- Writing down uses Whisper by OpenAI, and speaking uses Kokoro. Both may be used in a business.
- Videos in H.264, H.265 and AAC are covered by patents in some countries. Making a few videos for yourself is rarely a problem. Ask a lawyer before you sell a large video service.

## Run it on Windows

You need [Rust](https://rustup.rs) and nothing else. The first build downloads the right toolchain and takes a few minutes.

```powershell
cargo run --release
```

Open <http://127.0.0.1:8080> and create the admin account.

## Run it on Linux

The Linux build has not been tested yet. It needs a C compiler, `pkg-config` and the OpenSSL headers.

```sh
RUSTUP_TOOLCHAIN=stable cargo run --release
```

## Set it up for a client

1. Copy this repository.
2. Edit `client.toml`: name, colours, time zone, and which apps are on.
3. Replace `branding/logo.svg`.
4. Start it and create the admin account **before** the site is reachable from the internet. Until then, the first visitor could create it.
5. Put it behind a web server that provides HTTPS, pass on the original `Host` header, and set `secure_cookies = true`.

Back up the `data` folder while the program is stopped. It holds everything.

## Test it

```powershell
cargo test
```

The tests start the real server on a free port and use it like a browser would.

## More apps

This project is made from [rust-client-starter](https://github.com/txrunx/rust-client-starter), which has all apps together in one dashboard.
