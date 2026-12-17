// Cast button for the device session: sends this page's video pass URLs to a Chromecast.
import { log, param } from "./common.js";

/**
 * Loads Google's Cast sender library (Chrome only; it needs a secure page such as
 * http://localhost) and, once a Cast session starts, asks the receiver to play the session's
 * playlist. The Chromecast fetches the URLs itself, so they must use an address it can reach:
 * pass ?cast_base=http://<server address on your network>:8740 to the page.
 * ?receiver=<app id> picks a custom receiver; the default is Google's Default Media Receiver.
 */
export function setupCast(session, { withVtt = false } = {}) {
  const box = document.getElementById("cast");
  if (!box) return;
  window.__onGCastApiAvailable = (ok) => {
    if (!ok) return log("Cast: not available in this browser");
    const ctx = cast.framework.CastContext.getInstance();
    ctx.setOptions({
      receiverApplicationId: param("receiver", chrome.cast.media.DEFAULT_MEDIA_RECEIVER_APP_ID),
      autoJoinPolicy: chrome.cast.AutoJoinPolicy.ORIGIN_SCOPED,
    });
    const player = new cast.framework.RemotePlayer();
    const controller = new cast.framework.RemotePlayerController(player);
    box.hidden = false;
    ctx.addEventListener(cast.framework.CastContextEventType.SESSION_STATE_CHANGED, async (e) => {
      log(`Cast: ${e.sessionState}`);
      if (e.sessionState !== "SESSION_STARTED") return;
      const base = param("cast_base", location.origin);
      const info = new chrome.cast.media.MediaInfo(base + session.playlist, "application/x-mpegurl");
      info.hlsSegmentFormat = chrome.cast.media.HlsSegmentFormat.TS;
      info.streamType = chrome.cast.media.StreamType.BUFFERED;
      const req = new chrome.cast.media.LoadRequest(info);
      if (withVtt) {
        const t = new chrome.cast.media.Track(1, chrome.cast.media.TrackType.TEXT);
        Object.assign(t, {
          trackContentId: base + session.vtt,
          trackContentType: "text/vtt",
          subtype: chrome.cast.media.TextTrackType.SUBTITLES,
          name: "Plain",
          language: "en",
        });
        info.tracks = [t];
        req.activeTrackIds = [1];
      }
      log(`Cast: loading ${base}${session.playlist.slice(0, 12)}…`);
      try {
        await ctx.getCurrentSession().loadMedia(req);
        log("Cast: media loaded");
      } catch (err) {
        log(`Cast: load failed (${err})`);
      }
    });
    controller.addEventListener(cast.framework.RemotePlayerEventType.IS_PAUSED_CHANGED, () =>
      log(`Cast: ${player.isPaused ? "paused" : "playing"} at ${player.currentTime.toFixed(1)}s`),
    );
    document.getElementById("cast-seek").onclick = () => {
      const t = 5 + Math.random() * (session.duration - 15);
      log(`Cast: seek the TV to ${t.toFixed(1)}s; check the timecode on screen`);
      player.currentTime = t;
      controller.seek();
    };
  };
  const s = document.createElement("script");
  s.src = "https://www.gstatic.com/cv/js/sender/v1/cast_sender.js?loadCastFramework=1";
  document.head.appendChild(s);
}
