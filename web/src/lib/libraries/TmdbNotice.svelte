<!-- The logo and the notice that TMDb's terms ask for, word for word. The logo is theirs and stays as it is. -->
<script lang="ts">
  import { m } from "#messages";
  // As a file: a small one would go into the page as `data:`, which the page policy doesn't allow.
  import logo from "./tmdb.svg?url&no-inline";
</script>

<div>
  <a href="https://www.themoviedb.org/"><img src={logo} width="154" height="20" alt={m.tmdb_name()} /></a>
  <p>{m.tmdb_notice()}</p>
</div>

<style>
  div {
    display: grid;
    gap: var(--rf-space-xs);
    justify-items: start;
  }

  a {
    display: flex;
    align-items: center;
    min-height: var(--rf-target);
  }

  p {
    font-size: var(--rf-size-small);
    color: var(--rf-quiet);
  }
</style>
