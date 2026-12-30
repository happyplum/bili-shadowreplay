<script lang="ts">
  import { ExternalLink } from "lucide-svelte";

  let { bvid }: { bvid: string } = $props();
</script>

<a
  class="ui-badge ui-badge-success hover:underline"
  href={`https://www.bilibili.com/video/${bvid}`}
  title={`在 B 站查看稿件 ${bvid}`}
  target="_blank"
  rel="noopener noreferrer"
>
  已投稿
  <ExternalLink size={11} aria-hidden="true" />
</a>
