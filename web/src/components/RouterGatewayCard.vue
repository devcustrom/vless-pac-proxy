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
const vpnEnabled = computed(() => settings.value.vpnEnabled === true)
const dpiEnabled = computed(() => settings.value.dpiEnabled === true)
const busy = ref('')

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

function enableVpn() {
  return run('vpn-on', () => post('/api/router/config', { vpnEnabled: true }))
}

function disableVpn() {
  return run('vpn-off', () => post('/api/router/config', { vpnEnabled: false }))
}

function enableDpi() {
  return run('dpi-on', () => post('/api/router/config', { dpiEnabled: true }))
}

function disableDpi() {
  return run('dpi-off', () => post('/api/router/config', { dpiEnabled: false }))
}

function enableAll() {
  return run('all-on', () => post('/api/router/config', { vpnEnabled: true, dpiEnabled: true }))
}

function connect() {
  return run('connect', () => post('/api/router/connect', {}))
}

function disconnect() {
  return run('disconnect', () => post('/api/router/disconnect', {}))
}
</script>

<template>
  <Card v-if="r" title="VPN-шлюз NanoPi" description="Прозрачный шлюз для всех устройств LAN. Маршрут каждого домена выбирается автоматически: напрямую → DPI → VPN.">
    <template #icon><Shield class="h-4 w-4 text-primary" /></template>
    <div class="space-y-4">
      <div class="flex flex-wrap items-center gap-2">
        <Badge :variant="vpnEnabled ? 'success' : 'outline'">
          VPN {{ vpnEnabled ? 'включён' : 'выключен' }}
        </Badge>
        <Badge :variant="dpiEnabled ? 'warning' : 'outline'">
          DPI {{ dpiEnabled ? 'включён' : 'выключен' }}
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
          Профиль не выбран — VPN-маршруты недоступны, используются direct/DPI.
          Добавьте профиль во вкладке
          <RouterLink class="text-primary underline" to="/channels">Каналы</RouterLink>.
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <Button :loading="busy === 'vpn-on'" :disabled="vpnEnabled || !!busy" @click="enableVpn">
          <Power class="h-3.5 w-3.5" />
          Включить VPN
        </Button>
        <Button variant="outline" :loading="busy === 'vpn-off'" :disabled="!vpnEnabled || !!busy" @click="disableVpn">
          Выключить VPN
        </Button>
        <Button :loading="busy === 'dpi-on'" :disabled="dpiEnabled || !!busy" @click="enableDpi">
          Включить DPI
        </Button>
        <Button variant="outline" :loading="busy === 'dpi-off'" :disabled="!dpiEnabled || !!busy" @click="disableDpi">
          Выключить DPI
        </Button>
        <Button variant="ghost" :loading="busy === 'all-on'" :disabled="(vpnEnabled && dpiEnabled) || !!busy" @click="enableAll">
          Включить VPN + DPI
        </Button>
        <Button variant="ghost" :loading="busy === 'connect'" :disabled="!activeProfile || vpnEnabled || !!busy" @click="connect">
          Подключить профиль
        </Button>
        <Button variant="ghost" :loading="busy === 'disconnect'" :disabled="(!vpnEnabled && !dpiEnabled) || !!busy" @click="disconnect">
          Выключить шлюз
        </Button>
        <RouterLink to="/dpi" class="text-xs text-primary hover:underline">
          Настройки DPI →
        </RouterLink>
      </div>

      <p v-if="runtime.lastError" class="rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive">
        {{ runtime.lastError }}
      </p>
    </div>
  </Card>
</template>
