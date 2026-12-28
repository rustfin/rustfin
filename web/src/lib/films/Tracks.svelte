<!-- The sounds and subtitles of a film that plays, to choose from. -->
<script lang="ts">
  import type { PlaybackPass } from "@rustfin/toolkit";
  import { m } from "#messages";
  import { wordsOf } from "./tracks.ts";

  type Props = {
    playback: PlaybackPass;
    kind: "film" | "episode";
    /** What is heard, or will be in a moment. */
    sound: number | null | undefined;
    /** Another sound is on its way. */
    isChanging: boolean;
    subtitle: string | null;
    problem: string;
    onsound: (index: number) => void;
    onsubtitle: (id: string | null) => void;
  };
  let { playback, kind, sound, isChanging, subtitle, problem, onsound, onsubtitle }: Props = $props();

  const name = $props.id();
  let sounds = $derived(wordsOf(playback.sounds));
  let subtitles = $derived(wordsOf(playback.subtitles));
</script>

{#if playback.sounds.length > 1}
  <fieldset>
    <legend>{m.tracks_sound()}</legend>
    {#each playback.sounds as track, i (track.index)}
      <label class="tick">
        <input
          type="radio"
          name="{name}-sound"
          checked={track.index === sound}
          onchange={() => onsound(track.index)}
        />
        {@render words(sounds[i]!)}
      </label>
    {/each}
  </fieldset>
{/if}
{#if playback.subtitles.length}
  <fieldset>
    <legend>{m.tracks_subtitles()}</legend>
    <label class="tick">
      <input
        type="radio"
        name="{name}-subtitles"
        checked={subtitle === null}
        onchange={() => onsubtitle(null)}
      />
      {m.tracks_off()}
    </label>
    {#each playback.subtitles as track, i (track.id)}
      <label class="tick">
        <input
          type="radio"
          name="{name}-subtitles"
          checked={track.id === subtitle}
          onchange={() => onsubtitle(track.id)}
        />
        {@render words(subtitles[i]!)}
      </label>
    {/each}
  </fieldset>
{:else if playback.has_picture_subtitles}
  <p>{m.tracks_pictures({ kind })}</p>
{/if}
<!-- Always there: a screen reader only reads what appears in a place it knows. -->
<p class="hint" role="status">{isChanging ? m.tracks_changing() : ""}</p>
<p class="error" role="alert">{problem}</p>

{#snippet words({ language, about }: ReturnType<typeof wordsOf>[number])}
  <span>{language} {#if about}<span class="about">{about}</span>{/if}</span>
{/snippet}

<style>
  fieldset {
    min-width: 0;
    padding: 0;
    margin: 0;
    border: 0;
  }

  fieldset + fieldset {
    margin-top: var(--rf-space-m);
  }

  legend {
    padding: 0;
    font-weight: 600;
  }

  label {
    font-weight: 400;
  }

  label span {
    min-width: 0;
  }

  .about {
    display: block;
    font-size: var(--rf-size-small);
    color: var(--rf-quiet);
  }
</style>
