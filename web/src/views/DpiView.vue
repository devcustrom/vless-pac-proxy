<script setup>
import RouterDpiCard from '@/components/RouterDpiCard.vue'

defineProps({ s: { type: Object, required: true } })
</script>

<template>
  <div class="mx-auto max-w-3xl">
    <RouterDpiCard :s="s" />
  </div>
</template>
