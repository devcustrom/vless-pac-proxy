<script setup>
import ZapretSimpleCard from '@/components/ZapretSimpleCard.vue'
import RouterDpiCard from '@/components/RouterDpiCard.vue'

const routerMode = !!window.__WPC_ROUTER__
defineProps({ s: { type: Object, required: true } })
</script>

<template>
  <div class="mx-auto max-w-3xl">
    <RouterDpiCard v-if="routerMode" :s="s" />
    <ZapretSimpleCard v-else :s="s" />
  </div>
</template>
