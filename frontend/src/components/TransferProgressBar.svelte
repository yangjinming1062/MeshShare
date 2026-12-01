<script lang="ts">
  export let ratio: number;
  export let label: string;
  export let status: string;
</script>

<div class="transfer-progress">
  <div class="progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(ratio * 100)} aria-label={label}>
    <span class="progress-fill" style="--p:{ratio}"></span>
  </div>
  <span>{status}</span>
</div>
