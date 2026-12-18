<script setup>
import { computed, ref, watch } from 'vue'
import { Activity, Shield, Wifi } from 'lucide-vue-next'
import { RouterLink } from 'vue-router'
import { post } from '@/lib/store'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Switch from '@/components/ui/Switch.vue'

const props = defineProps({ s: { type: Object, required: true } })
const r = computed(() => props.s?.router || null)
const settings = computed(() => r.value?.settings || {})
const runtime = computed(() => r.value?.runtime || {})
const activeProfile = computed(() => settings.value.activeProfile || null)
const vpnEnabled = computed(() => settings.value.vpnEnabled === true)
const dpiEnabled = computed(() => settings.value.dpiEnabled === true)
const masterOn = computed(() => vpnEnabled.value || dpiEnabled.value)
const busy = ref('')

const STORAGE_KEY = 'wpc.router.bypassMethods'

function defaultMethods() {
  return { vpn: !!activeProfile.value, dpi: true }
}

function readSavedMethods() {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw)
    if (typeof parsed?.vpn !== 'boolean' || typeof parsed?.dpi !== 'boolean') return null
    return { vpn: parsed.vpn, dpi: parsed.dpi }
  } catch {
    return null
  }
}

function persistMethods(value) {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(value))
  } catch {
    /* localStorage может быть недоступен */
  }
}

const methods = ref(readSavedMethods() || defaultMethods())

watch(
  [vpnEnabled, dpiEnabled],
  ([vpn, dpi]) => {
    if (vpn || dpi) {
      methods.value = { vpn, dpi }
      persistMethods(methods.value)
    }
  },
  { immediate: true },
)

function refreshStatus() {
  window.dispatchEvent(new Event('wpc:status-refresh'))
}

async function run(key, fn) {
  busy.value = key
  try {
    await fn()
    refreshStatus()
  } catch {
    /* тост уже показан */
  } finally {
    busy.value = ''
  }
}

function setMaster(enabled) {
  if (!enabled) {
    return run('master-off', () =>
      post('/api/router/config', { vpnEnabled: false, dpiEnabled: false }),
    )
  }
  let next = { ...methods.value }
  if (!next.vpn && !next.dpi) next = defaultMethods()
  methods.value = next
  persistMethods(next)
  return run('master-on', () =>
    post('/api/router/config', { vpnEnabled: next.vpn, dpiEnabled: next.dpi }),
  )
}

function setMethod(key, enabled) {
  if (!masterOn.value) return
  const next = { ...methods.value, [key]: enabled }
  methods.value = next
  persistMethods(next)
  return run(`method-${key}`, () =>
    post('/api/router/config', { vpnEnabled: next.vpn, dpiEnabled: next.dpi }),
  )
}
</script>

<template>
  <Card
    v-if="r"
    title="VPN-шлюз NanoPi"
    description="Прозрачный шлюз для всех устройств LAN. Маршрут каждого домена выбирается автоматически: напрямую → DPI → VPN."
  >
    <template #icon><Shield class="h-4 w-4 text-primary" /></template>
    <div class="space-y-4">
      <div class="flex flex-wrap items-center gap-2">
        <Badge :variant="masterOn ? 'success' : 'outline'">
          Обход {{ masterOn ? 'включён' : 'выключен' }}
        </Badge>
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

      <div class="space-y-3 rounded-lg border bg-muted/30 p-3">
        <div class="flex items-center justify-between gap-3">
          <div class="min-w-0">
            <div class="text-sm font-medium">Включить обход</div>
            <div class="text-xs text-muted-foreground">
              Главный выключатель обхода для всех устройств LAN. Когда выключен,
              трафик идёт напрямую и способы ниже не используются.
            </div>
          </div>
          <Switch
            :model-value="masterOn"
            :disabled="!!busy"
            @update:model-value="setMaster"
          />
        </div>

        <div
          class="space-y-3 border-t pt-3 transition-opacity"
          :class="!masterOn ? 'opacity-50' : ''"
        >
          <div class="flex items-center justify-between gap-3">
            <div class="min-w-0">
              <div class="text-sm font-medium">VPN</div>
              <div class="text-xs text-muted-foreground">
                Использовать VPN-профиль в цепочке direct → DPI → VPN
                <template v-if="!activeProfile"> (профиль не выбран — шаг VPN будет пропущен)</template>.
              </div>
            </div>
            <Switch
              :model-value="methods.vpn"
              :disabled="!masterOn || !!busy"
              @update:model-value="(value) => setMethod('vpn', value)"
            />
          </div>

          <div class="flex items-center justify-between gap-3">
            <div class="min-w-0">
              <div class="text-sm font-medium">Обход DPI</div>
              <div class="text-xs text-muted-foreground">
                Использовать ByeDPI/ciadpi с автоподбором стратегии для доменов,
                которые не открываются напрямую.
              </div>
            </div>
            <Switch
              :model-value="methods.dpi"
              :disabled="!masterOn || !!busy"
              @update:model-value="(value) => setMethod('dpi', value)"
            />
          </div>
        </div>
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

      <div class="flex flex-wrap items-center gap-3 text-xs">
        <RouterLink to="/dpi" class="text-primary hover:underline">
          Настройки DPI →
        </RouterLink>
        <RouterLink to="/channels" class="text-primary hover:underline">
          Каналы и профили →
        </RouterLink>
        <span v-if="masterOn && !methods.vpn && !methods.dpi" class="text-muted-foreground">
          Выберите хотя бы один способ обхода.
        </span>
      </div>

      <p v-if="runtime.lastError" class="rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive">
        {{ runtime.lastError }}
      </p>
    </div>
  </Card>
</template>
