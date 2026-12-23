<!-- A line that moves while a page waits for minutes, so that nobody thinks it hangs. The words beside it say why. -->
<div aria-hidden="true"></div>

<style>
  div {
    height: 0.125rem;
    overflow: hidden;
    background: var(--rf-line);
  }

  div::before {
    display: block;
    width: 25%;
    height: 100%;
    content: "";
    background: var(--rf-accent);
    animation: move 2.5s ease-in-out infinite alternate;
  }

  @keyframes move {
    to {
      transform: translateX(300%);
    }
  }

  /* All of it, or it would look like a part that is done. */
  @media (prefers-reduced-motion: reduce) {
    div::before {
      width: 100%;
      animation: none;
    }
  }
</style>
