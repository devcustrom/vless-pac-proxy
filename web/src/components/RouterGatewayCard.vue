<script setup>
import { computed, ref } from 'vue'
import { Activity, Power, Shield, Wifi } from 'lucide-vue-next'
import { RouterLink } from 'vue-router'
import { post } from '@/lib/store'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'

const props = defineProps({ s: { type: Object, required: true } })
const r = computed(() => props.s?.router || null)
const settings = computed(() => r.value?.settings || {})
const runtime = computed(() => r.value?.runtime || {})
const activeProfile = computed(() => settings.value.activeProfile || null)
const mode = computed(() => settings.value.mode || 'off')
const busy = ref('')

function modeLabel() {
  if (mode.value === 'vpn') return 'VPN для всей LAN'
  if (mode.value === 'dpi') return 'DPI без VPN'
  return 'Шлюз выключен'
}

async function run(key, fn, success) {
  busy.value = key
  try {
    await fn()
    if (success) success()
  } catch {
    /* тост уже показан */
  } finally {
    busy.value = ''
  }
}

function connect() {
  return run('connect', () => post('/api/router/connect', {}))
}

function disconnect() {
  return run('disconnect', () => post('/api/router/disconnect', {}))
}
</script>

<template>
  <Card v-if="r" title="VPN-шлюз NanoPi" description="Прозрачный шлюз для всех устройств в локальной сети.">
    <template #icon><Shield class="h-4 w-4 text-primary" /></template>
    <div class="space-y-4">
      <div class="flex flex-wrap items-center gap-2">
        <Badge :variant="mode === 'vpn' ? 'success' : mode === 'dpi' ? 'warning' : 'outline'">
          {{ modeLabel() }}
        </Badge>
        <Badge :variant="runtime.gatewayActive ? 'success' : 'outline'">
          {{ runtime.gatewayActive ? 'LAN-шлюз активен' : 'LAN-шлюз выключен' }}
        </Badge>
        <Badge :variant="runtime.xrayRunning ? 'success' : 'secondary'">
          <Activity class="h-3 w-3" />
          {{ runtime.xrayRunning ? 'Xray запущен' : 'Xray остановлен' }}
        </Badge>
        <Badge :variant="runtime.byedpiRunning ? 'success' : 'secondary'">
          <Wifi class="h-3 w-3" />
          {{ runtime.byedpiRunning ? `ByeDPI :${runtime.byedpiPort}` : 'ByeDPI остановлен' }}
        </Badge>
      </div>

      <div class="rounded-lg border bg-muted/30 p-3 text-sm">
        <div class="font-medium">Активный Xray-профиль</div>
        <div v-if="activeProfile" class="mt-1 text-muted-foreground">
          {{ activeProfile.name }} · {{ activeProfile.protocol }} {{ activeProfile.address }}:{{ activeProfile.port }}
        </div>
        <div v-else class="mt-1 text-muted-foreground">
          Профиль не выбран — добавьте и активируйте его во вкладке
          <RouterLink class="text-primary underline" to="/channels">Каналы</RouterLink>.
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <Button
          :loading="busy === 'connect'"
          :disabled="!activeProfile || mode === 'vpn'"
          @click="connect"
        >
          <Power class="h-3.5 w-3.5" />
          Включить VPN
        </Button>
        <Button
          variant="outline"
          :loading="busy === 'disconnect'"
          :disabled="mode === 'off'"
          @click="disconnect"
        >
          Выключить
        </Button>
        <Button v-if="mode === 'dpi'" variant="ghost" @click="disconnect">
          Выключить DPI без VPN
        </Button>
        <RouterLink to="/dpi" class="text-xs text-primary hover:underline">
          Настроить обход DPI →
        </RouterLink>
      </div>

      <p v-if="runtime.lastError" class="rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive">
        {{ runtime.lastError }}
      </p>
    </div>
  </Card>
</template>
