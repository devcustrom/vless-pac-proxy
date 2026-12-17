<script setup>
import { computed, ref, watch } from 'vue'
import { RefreshCw, Wifi } from 'lucide-vue-next'
import { post } from '@/lib/store'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Switch from '@/components/ui/Switch.vue'

const props = defineProps({ s: { type: Object, required: true } })
const r = computed(() => props.s?.router || null)
const settings = computed(() => r.value?.settings || {})
const runtime = computed(() => r.value?.runtime || {})
const strategies = computed(() => r.value?.strategies || [])
const busy = ref('')
const youtube = ref(true)
const dpiInVpn = ref(true)

watch(
  () => [settings.value.youtubeDpi, settings.value.dpiEnabled],
  ([y, d]) => {
    if (!busy.value) {
      youtube.value = y !== false
      dpiInVpn.value = d !== false
    }
  },
  { immediate: true },
)

async function run(key, fn) {
  busy.value = key
  try {
    await fn()
  } catch {
    /* тост уже показан */
  } finally {
    busy.value = ''
  }
}

function setDpiOnly(value) {
  return run('dpi-only', () => post('/api/router/dpi-only', { enabled: value }))
}

function setYoutube(value) {
  youtube.value = value
  return run('youtube', () => post('/api/router/config', { youtubeDpi: value }))
}

function setDpiInVpn(value) {
  dpiInVpn.value = value
  return run('dpi-vpn', () => post('/api/router/config', { dpiEnabled: value }))
}

function selectStrategy(id) {
  return run(`strategy:${id}`, () => post('/api/router/strategies/select', { id }))
}

function refreshStrategies() {
  return run('refresh', () => post('/api/router/strategies/refresh', {}))
}

function autoStrategy() {
  return run('auto', () => post('/api/router/strategies/auto', {}))
}
</script>

<template>
  <div v-if="r" class="space-y-4">
    <Card title="Обход DPI (ByeDPI)" description="Прозрачный обход для YouTube и прямых доменов через ciadpi.">
      <template #icon><Wifi class="h-4 w-4 text-primary" /></template>
      <div class="space-y-4">
        <div class="flex flex-wrap items-center gap-2">
          <Badge :variant="settings.mode === 'dpi' ? 'warning' : 'outline'">
            {{ settings.mode === 'dpi' ? 'DPI без VPN включён' : 'DPI без VPN выключен' }}
          </Badge>
          <Badge :variant="runtime.byedpiRunning ? 'success' : 'secondary'">
            {{ runtime.byedpiRunning ? `ByeDPI запущен :${runtime.byedpiPort}` : 'ByeDPI остановлен' }}
          </Badge>
          <Badge :variant="runtime.xrayRunning ? 'success' : 'secondary'">
            {{ runtime.xrayRunning ? 'Xray запущен' : 'Xray остановлен' }}
          </Badge>
          <Badge variant="outline">стратегий: {{ strategies.length }}</Badge>
        </div>

        <div class="flex items-center justify-between gap-3 rounded-lg border bg-muted/30 px-3 py-3">
          <div class="min-w-0">
            <div class="text-sm font-medium">DPI без VPN</div>
            <div class="text-xs text-muted-foreground">
              Весь трафик LAN идёт напрямую, YouTube и прямые домены — через ByeDPI. Если был включён VPN, шлюз переключится в этот режим.
            </div>
          </div>
          <Switch
            :model-value="settings.mode === 'dpi'"
            :disabled="!!busy"
            @update:model-value="setDpiOnly"
          />
        </div>

        <div class="flex items-center justify-between gap-3 rounded-lg border bg-muted/30 px-3 py-3">
          <div class="min-w-0">
            <div class="text-sm font-medium">YouTube через DPI</div>
            <div class="text-xs text-muted-foreground">Прямой путь для YouTube с fallback на VPN в VPN-режиме</div>
          </div>
          <Switch :model-value="youtube" :disabled="!!busy" @update:model-value="setYoutube" />
        </div>

        <div class="flex items-center justify-between gap-3 rounded-lg border bg-muted/30 px-3 py-3">
          <div class="min-w-0">
            <div class="text-sm font-medium">ByeDPI в VPN-режиме</div>
            <div class="text-xs text-muted-foreground">Использовать ciadpi для YouTube и прямых доменов, когда включён VPN</div>
          </div>
          <Switch :model-value="dpiInVpn" :disabled="!!busy" @update:model-value="setDpiInVpn" />
        </div>

        <div class="space-y-2">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="text-sm font-medium">Стратегия ciadpi</div>
            <div class="flex gap-2">
              <Button size="sm" variant="outline" :loading="busy === 'refresh'" @click="refreshStrategies">
                <RefreshCw class="h-3.5 w-3.5" />
                Zaprett
              </Button>
              <Button size="sm" variant="outline" :loading="busy === 'auto'" @click="autoStrategy">
                Авто-подбор
              </Button>
            </div>
          </div>
          <div class="max-h-72 space-y-1.5 overflow-auto pr-1">
            <button
              v-for="item in strategies"
              :key="item.id"
              type="button"
              class="flex w-full items-center justify-between gap-2 rounded-md border px-2.5 py-2 text-left text-xs transition-colors hover:bg-accent disabled:opacity-60"
              :class="settings.dpiStrategy === item.id ? 'border-primary bg-primary/5' : ''"
              :disabled="!!busy"
              @click="selectStrategy(item.id)"
            >
              <span class="min-w-0">
                <span class="block truncate font-medium">{{ item.name || item.id }}</span>
                <span class="block truncate text-muted-foreground">{{ item.id }} · {{ item.source }}</span>
              </span>
              <span class="flex shrink-0 items-center gap-1.5">
                <Badge v-if="item.latencyMs" variant="success">{{ item.latencyMs }} мс</Badge>
                <Badge v-else-if="item.available === false" variant="destructive">н/д</Badge>
                <Badge v-if="settings.dpiStrategy === item.id" variant="default">выбрана</Badge>
              </span>
            </button>
          </div>
          <p class="text-xs text-muted-foreground">
            Текущая: {{ settings.dpiStrategyName || settings.dpiStrategy || '—' }}
          </p>
        </div>

        <p v-if="runtime.lastError" class="rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive">
          {{ runtime.lastError }}
        </p>
      </div>
    </Card>
  </div>
</template>
