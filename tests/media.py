"""Generate HLS renditions, split streams and a silent portrait video locally.

Run scripts/fetch_media.py first. No online media or external site is needed.
"""
import functools
import os
import pathlib
import subprocess
import tempfile
import threading
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

ROOT = pathlib.Path(__file__).resolve().parents[1]
FFMPEG = ROOT / ".tools" / "media" / "ffmpeg.exe"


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
                            "-c:v","libopenh264","-g","15","-b:v","700k","-c:a","aac","-f","hls",
                            "-hls_time","1","-hls_playlist_type","vod", f"{height}.m3u8"], cwd=folder, check=True)
            master += (f"#EXT-X-STREAM-INF:BANDWIDTH={height * 3000},RESOLUTION={width}x{height},"
                       f'CODECS="avc1.42c01e,mp4a.40.2"\n{height}.m3u8\n')
        (folder / "variants.m3u8").write_text(master, "ascii")
        hls = ["-f","hls","-hls_time","1","-hls_playlist_type","vod"]
        for stem, width, height in [("portrait", 540, 960), ("picture", 640, 360)]:
            subprocess.run([FFMPEG, "-hide_banner","-v","error","-f","lavfi",
                "-i",f"testsrc2=size={width}x{height}:rate=15:duration=2",
                "-c:v","libopenh264","-g","15","-b:v","800k","-an",*hls,stem+".m3u8"],cwd=folder,check=True)
        subprocess.run([FFMPEG,"-hide_banner","-v","error","-f","lavfi","-i","sine=frequency=800:duration=2",
                        "-vn","-c:a","aac",*hls,"audio.m3u8"],cwd=folder,check=True)
        (folder/"silent.m3u8").write_text(
            '#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=540x960,CODECS="avc1.42c01e"\nportrait.m3u8\n',"ascii")
        (folder/"split.m3u8").write_text(
            '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="Tone",DEFAULT=YES,URI="audio.m3u8"\n'
            '#EXT-X-STREAM-INF:BANDWIDTH=950000,RESOLUTION=640x360,AUDIO="a",CODECS="avc1.42c01e,mp4a.40.2"\npicture.m3u8\n',"ascii")
        with ThreadingHTTPServer(("127.0.0.1",0),functools.partial(LocalHandler,directory=tmp)) as server:
            threading.Thread(target=server.serve_forever,daemon=True).start()
            try:
                subprocess.run(["cargo","test","--lib","local_media_fixture","--","--ignored","--nocapture"],
                    cwd=ROOT, check=True, env={**os.environ,
                    "RILL_FIXTURE_MEDIA_URL":f"http://127.0.0.1:{server.server_port}/variants.m3u8"},timeout=150)
            finally:
                server.shutdown()


if __name__ == "__main__":
    test()
