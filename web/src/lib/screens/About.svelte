<!-- What this server runs, and who made the parts of it. -->
<script lang="ts">
  import { m } from "#messages";
  import Frame from "../Frame.svelte";
  import TmdbNotice from "../libraries/TmdbNotice.svelte";
  import { ask, Loaded } from "../session.svelte.ts";
  import TopBar from "../TopBar.svelte";

  const server = new Loaded((options) => ask((client) => client.getServer(options)));
</script>

<Frame title={m.about_title()} isWide>
  {#snippet bar()}<TopBar />{/snippet}
  <p>
    {server.data ? m.about_version({ version: server.data.version }) : server.problem?.message}
  </p>
  <p class="license">{m.about_license()}</p>
  <ul class="links">
    <li><a class="quiet" href="https://github.com/rustfin/rustfin">{m.about_source()}</a></li>
    <li>
      <a class="quiet" href="https://github.com/rustfin/rustfin/blob/main/LICENSE">
        {m.about_license_text()}
      </a>
    </li>
  </ul>
  <section>
    <h2>{m.about_films()}</h2>
    <TmdbNotice />
  </section>
  <section>
    <h2>{m.about_playing()}</h2>
    <p>{m.about_ffmpeg()}</p>
    <p>{m.about_hls()}</p>
    <ul class="links">
      <li><a class="quiet" href="https://ffmpeg.org/">{m.about_ffmpeg_site()}</a></li>
      <li><a class="quiet" href="https://ffmpeg.org/legal.html">{m.about_ffmpeg_license()}</a></li>
      <li><a class="quiet" href="https://github.com/video-dev/hls.js">{m.about_hls_source()}</a></li>
    </ul>
  </section>
</Frame>

<style>
  .license {
    margin-top: var(--rf-space-m);
  }

  .links {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--rf-space-l);
  }
</style>
