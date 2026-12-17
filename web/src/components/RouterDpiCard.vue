<script setup>
import { computed, ref } from 'vue'
import { Activity, RefreshCw, Wifi } from 'lucide-vue-next'
import { RouterLink } from 'vue-router'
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
const desktopEnabled = computed(() => !!props.s?.dpiEnabled)
const desktopRunning = computed(() => !!props.s?.dpiRunning)
const desktopPort = computed(() => props.s?.dpiPort || 0)
const desktopStrategy = computed(() => props.s?.dpiStrategy || 'strategy-default')
const states = computed(() => props.s?.domainStates || {})
const brokenDomains = computed(() =>
  Object.values(states.value).filter((state) => state.directBroken),
)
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

function setDpi(value) {
  return run('dpi', () => post('/api/router/config', { dpiEnabled: value }))
}

function refreshStrategies() {
  return run('refresh', () => post('/api/router/strategies/refresh', {}))
}

function autoStrategy() {
  return run('auto', () => post('/api/router/strategies/auto', {}))
}

function refreshStatus() {
  window.dispatchEvent(new Event('wpc:status-refresh'))
}

function setDesktopDpi(value) {
  return run('desktop-dpi', async () => {
    await post('/api/dpi', { enabled: value })
    refreshStatus()
  })
}

function autoDesktopStrategy() {
  return run('desktop-auto', async () => {
    await post('/api/dpi', { auto: true })
    refreshStatus()
  })
}
</script>

<template>
  <div class="space-y-4">
    <Card
      v-if="r"
      title="Обход DPI (ByeDPI)"
      description="Единый каталог Zaprett byedpi. Стратегия подбирается автоматически под проблемный домен + глобальный fallback."
    >
      <template #icon><Wifi class="h-4 w-4 text-primary" /></template>
      <div class="space-y-4">
        <div class="flex flex-wrap items-center gap-2">
          <Badge :variant="settings.dpiEnabled ? 'success' : 'outline'">
            DPI {{ settings.dpiEnabled ? 'включён' : 'выключен' }}
          </Badge>
          <Badge :variant="runtime.byedpiRunning ? 'success' : 'secondary'">
            {{ runtime.byedpiRunning ? `ciadpi :${runtime.byedpiPort}` : 'ciadpi остановлен' }}
          </Badge>
          <Badge :variant="runtime.xrayRunning ? 'success' : 'secondary'">
            {{ runtime.xrayRunning ? 'Xray запущен' : 'Xray остановлен' }}
          </Badge>
          <Badge variant="outline">стратегий: {{ strategies.length }}</Badge>
        </div>

        <div class="flex items-center justify-between gap-3 rounded-lg border bg-muted/30 px-3 py-3">
          <div class="min-w-0">
            <div class="text-sm font-medium">Обход DPI</div>
            <div class="text-xs text-muted-foreground">
              Включает шаг DPI в автоматической цепочке direct → DPI → VPN.
              Домены с пометкой «Напрямую не открывается» идут через подобранную стратегию;
              если DPI не помог — через VPN. При выключенном DPI проблемные домены сразу идут в VPN.
            </div>
          </div>
          <Switch :model-value="!!settings.dpiEnabled" :disabled="!!busy" @update:model-value="setDpi" />
        </div>

        <div class="space-y-2">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="text-sm font-medium">Автоподбор стратегий</div>
            <div class="flex gap-2">
              <Button size="sm" variant="outline" :loading="busy === 'refresh'" :disabled="!!busy" @click="refreshStrategies">
                <RefreshCw class="h-3.5 w-3.5" />
                Обновить каталог
              </Button>
              <Button size="sm" variant="outline" :loading="busy === 'auto'" :disabled="!!busy" @click="autoStrategy">
                Подобрать сейчас
              </Button>
            </div>
          </div>
          <p class="text-xs text-muted-foreground">
            Активная fallback-стратегия: {{ settings.dpiStrategyName || settings.dpiStrategy || '—' }}.
            Ручной выбор не требуется: при проверке домена стратегии перебираются и лучшая сохраняется.
          </p>
          <div v-if="brokenDomains.length" class="rounded-lg border bg-muted/30 p-3 text-xs">
            <div class="mb-1 font-medium">Домены с пометкой «Напрямую не открывается»: {{ brokenDomains.length }}</div>
            <div class="flex flex-wrap gap-1.5">
              <Badge v-for="item in brokenDomains.slice(0, 12)" :key="item.domain" variant="warning">
                {{ item.domain }}<template v-if="item.dpiStrategy"> · {{ item.dpiStrategy }}</template>
              </Badge>
            </div>
          </div>
        </div>

        <p v-if="runtime.lastError" class="rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive">
          {{ runtime.lastError }}
        </p>
      </div>
    </Card>

    <Card
      v-else
      title="Обход DPI (ByeDPI)"
      description="Локальный ciadpi-адаптер: домены с пометкой «Напрямую не открывается» идут через DPI, при неудаче — VPN."
    >
      <template #icon><Wifi class="h-4 w-4 text-primary" /></template>
      <div class="space-y-4 text-sm">
        <div class="flex flex-wrap items-center gap-2">
          <Badge :variant="desktopEnabled ? 'success' : 'outline'">
            DPI {{ desktopEnabled ? 'включён' : 'выключен' }}
          </Badge>
          <Badge :variant="desktopRunning ? 'success' : 'secondary'">
            {{ desktopRunning ? `ciadpi :${desktopPort}` : 'ciadpi остановлен' }}
          </Badge>
          <Badge v-if="brokenDomains.length" variant="warning">
            «Напрямую не открывается»: {{ brokenDomains.length }}
          </Badge>
          <RouterLink to="/routing" class="text-xs text-primary hover:underline">
            Домены и маршруты →
          </RouterLink>
        </div>

        <div class="flex items-center justify-between gap-3 rounded-lg border bg-muted/30 px-3 py-3">
          <div class="min-w-0">
            <div class="text-sm font-medium">Обход DPI</div>
            <div class="text-xs text-muted-foreground">
              Запускает локальный ByeDPI/ciadpi и включает шаг DPI в цепочке direct → DPI → VPN.
              При первом включении ciadpi скачивается автоматически (Windows x64 / Linux x64/arm64).
            </div>
          </div>
          <Switch :model-value="desktopEnabled" :disabled="!!busy" @update:model-value="setDesktopDpi" />
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2">
          <p class="text-xs text-muted-foreground">
            Глобальный fallback: {{ desktopStrategy || '—' }}. Ручной список стратегий не требуется.
          </p>
          <Button size="sm" variant="outline" :loading="busy === 'desktop-auto'" :disabled="!!busy" @click="autoDesktopStrategy">
            Подобрать стратегию
          </Button>
        </div>

        <div v-if="brokenDomains.length" class="rounded-lg border bg-muted/30 p-3 text-xs">
          <div class="flex flex-wrap gap-1.5">
            <Badge v-for="item in brokenDomains.slice(0, 12)" :key="item.domain" variant="warning">
              {{ item.domain }}<template v-if="item.dpiStrategy"> · {{ item.dpiStrategy }}</template>
            </Badge>
          </div>
        </div>
      </div>
    </Card>
  </div>
</template>
