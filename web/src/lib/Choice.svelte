<!-- One question of a form, and its answers. None is chosen beforehand. -->
<script lang="ts">
  import { getForm } from "./form.ts";

  type Props = {
    name: string;
    label: string;
    hint: string;
    options: { value: string; label: string }[];
    value: string;
  };
  let { name, label, hint, options, value = $bindable() }: Props = $props();

  const id = $props.id();
  const form = getForm();
  let isWrong = $derived(form.wrong === name);
</script>

<fieldset role="radiogroup" aria-invalid={isWrong} aria-describedby="{id}-hint {id}-error">
  <legend>{label}</legend>
  <p class="hint" id="{id}-hint">{hint}</p>
  {#each options as option (option.value)}
    <label class="tick">
      <input type="radio" {name} value={option.value} required bind:group={value} />
      {option.label}
    </label>
  {/each}
  <!-- Always there: a screen reader only reads what appears in a place it knows. -->
  <p class="error" id="{id}-error" role="alert">{isWrong ? form.error : ""}</p>
</fieldset>

<style>
  fieldset {
    min-width: 0;
    padding: 0;
    margin: 0;
    border: 0;
  }

  legend {
    padding: 0;
    font-weight: 600;
    text-wrap: balance;
  }

  .hint {
    margin-block: var(--rf-space-xs) var(--rf-space-s);
  }

  label {
    font-weight: 400;
  }
</style>
