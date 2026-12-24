<script setup>
import OpenVpnCard from '@/components/OpenVpnCard.vue'

defineProps({ s: { type: Object, required: true } })
</script>

<template>
  <div class="grid items-start gap-4">
    <OpenVpnCard :s="s" />
  </div>
</template>
