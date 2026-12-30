"""Generate HLS renditions, captions, split streams and a local playlist.

On Windows run scripts/fetch_media.py first. On Unix install FFmpeg and yt-dlp. No online media or external site is needed.
"""
import functools
import os
import pathlib
import shutil
import subprocess
import tempfile
import threading
from http.server import SimpleHTTPRequestHandler

if __package__:
    from .fixture import LoopbackServer
else:
    from fixture import LoopbackServer


ROOT = pathlib.Path(__file__).resolve().parents[1]
FFMPEG = ROOT / ".tools/media/ffmpeg.exe" if os.name == "nt" else shutil.which("ffmpeg")
ENCODER = "libopenh264" if os.name == "nt" else "libx264"


class LocalHandler(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def test():
    with tempfile.TemporaryDirectory() as tmp:
        folder = pathlib.Path(tmp)
        master = "#EXTM3U\n#EXT-X-VERSION:3\n"
        for width, height in [(320,180),(640,360)]:
            subprocess.run([FFMPEG, "-hide_banner", "-v", "error", "-f", "lavfi",
                            "-i", f"testsrc2=size={width}x{height}:rate=15:duration=2",
                            "-f", "lavfi", "-i","sine=frequency=600:duration=2",
                            "-c:v",ENCODER,"-g","15","-b:v","700k","-c:a","aac","-f","hls",
                            "-hls_time","1","-hls_playlist_type","vod", f"{height}.m3u8"], cwd=folder, check=True)
            master += (f"#EXT-X-STREAM-INF:BANDWIDTH={height * 3000},RESOLUTION={width}x{height},"
                       f'CODECS="avc1.42c01e,mp4a.40.2"\n{height}.m3u8\n')
        (folder / "variants.m3u8").write_text(master, "ascii")
        hls = ["-f","hls","-hls_time","1","-hls_playlist_type","vod"]
        # A 1.6-second clip displays as 2s in the quality dialog.
        for stem, width, height, duration in [("portrait", 540, 960, 1.6), ("picture", 640, 360, 2)]:
            subprocess.run([FFMPEG, "-hide_banner","-v","error","-f","lavfi",
                "-i",f"testsrc2=size={width}x{height}:rate=15:duration={duration}",
                "-c:v",ENCODER,"-g","15","-b:v","800k","-an",*hls,stem+".m3u8"],cwd=folder,check=True)
        subprocess.run([FFMPEG,"-hide_banner","-v","error","-f","lavfi","-i","sine=frequency=800:duration=2",
                        "-vn","-c:a","aac",*hls,"audio.m3u8"],cwd=folder,check=True)
        (folder/"silent.m3u8").write_text(
            '#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=540x960,CODECS="avc1.42c01e"\nportrait.m3u8\n',"ascii")
        (folder/"split.m3u8").write_text(
            '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="Tone",DEFAULT=YES,URI="audio.m3u8"\n'
            '#EXT-X-STREAM-INF:BANDWIDTH=950000,RESOLUTION=640x360,AUDIO="a",CODECS="avc1.42c01e,mp4a.40.2"\npicture.m3u8\n',"ascii")
        (folder / "cues.vtt").write_text(
            "WEBVTT\n\n00:00:00.200 --> 00:00:00.800\nFirst cue\n\n"
            "00:00:01.100 --> 00:00:01.800\nFinal cue\n\n", "utf-8")
        (folder / "auto.vtt").write_text(
            "WEBVTT\nKind: captions\nLanguage: en\n\n"
            "00:00:00.100 --> 00:00:00.900 align:start position:0%\n\n"
            "Automatic cue<00:00:00.500><c> sample</c>\n\n"
            "00:00:00.900 --> 00:00:01.500 align:start position:0%\nSecond row\n\n", "utf-8")
        (folder / "captioned.m3u8").write_text(
            '#EXTM3U\n#EXT-X-VERSION:3\n'
            '#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="subs",LANGUAGE="en-US",NAME="English",'
            'DEFAULT=NO,AUTOSELECT=YES,URI="cues.vtt"\n'
            '#EXT-X-STREAM-INF:BANDWIDTH=700000,RESOLUTION=320x180,SUBTITLES="subs",'
            'CODECS="avc1.42c01e,mp4a.40.2"\n180.m3u8\n', "ascii")
        # The generic HTML extractor derives its IDs from the filename,
        # producing eleven-character IDs without contacting a media provider.
        (folder / "rilltests.html").write_text(
            "<!doctype html><title>Fixture list</title>"
            + "".join(f'<video controls src="sample{i}.mp4"></video>' for i in range(3)), "ascii")
        with LoopbackServer(("127.0.0.1",0),functools.partial(LocalHandler,directory=tmp)) as server:
            threading.Thread(target=server.serve_forever,daemon=True).start()
            try:
                subprocess.run(["cargo","test","--offline","--locked","--lib","local_media_fixture","--","--ignored","--nocapture"],
                    cwd=ROOT, check=True, env={**os.environ,
                    "RILL_FIXTURE_MEDIA_URL":f"http://127.0.0.1:{server.server_port}/variants.m3u8"},timeout=240)
            finally:
                server.shutdown()


if __name__ == "__main__":
    test()
