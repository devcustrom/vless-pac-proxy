<script setup>
import { computed, ref, watch } from 'vue'
import {
  ArrowUpRight,
  Copy,
  Globe,
  Power,
  RefreshCw,
  Save,
  Shield,
  Terminal,
  Wifi,
} from 'lucide-vue-next'
import { notify, post } from '@/lib/store'
import { useXrayConfigsQuery } from '@/lib/queries'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Switch from '@/components/ui/Switch.vue'

const props = defineProps({ s: { type: Object, required: true } })
const r = computed(() => props.s?.router || null)
const settings = computed(() => r.value?.settings || {})
const runtime = computed(() => r.value?.runtime || {})
const xrayQuery = useXrayConfigsQuery()
const configs = computed(() => xrayQuery.data.value?.configs || [])

const busy = ref('')
const dirty = ref(false)
const form = ref({
  lanIf: '',
  lanIp: '',
  localIp: '',
  localDomain: '',
  webProxyUser: '',
  youtubeDpi: true,
  dpiEnabled: true,
})
const directText = ref('')
const logs = ref('')
const logsOpen = ref(false)

function fillForm() {
  if (!r.value) return
  const s = settings.value
  form.value = {
    lanIf: s.lanIf || '',
    lanIp: s.lanIp || '',
    localIp: s.localIp || '',
    localDomain: s.localDomain || '',
    webProxyUser: '',
    youtubeDpi: !!s.youtubeDpi,
    dpiEnabled: !!s.dpiEnabled,
  }
  form.value.webProxyUser = r.value.webProxy?.user || ''
  directText.value = (r.value.directDomains || []).join('\n')
  dirty.value = false
}

watch(
  () => r.value?.settings,
  () => {
    if (!dirty.value) fillForm()
  },
  { immediate: true, deep: true },
)

function markDirty() {
  dirty.value = true
}

const mode = computed(() => settings.value.mode || 'off')
const strategies = computed(() => r.value?.strategies || [])
const activeProfile = computed(() => settings.value.activeProfile || null)

function modeLabel() {
  if (mode.value === 'vpn') return 'VPN + LAN'
  if (mode.value === 'dpi') return 'DPI без VPN'
  return 'Выключен'
}

async function run(key, fn, success) {
  busy.value = key
  try {
    await fn()
    if (success) notify(success)
  } catch {
    /* тост уже показан в post() */
  } finally {
    busy.value = ''
  }
}

function connect(slug) {
  return run(
    'connect',
    () => post('/api/router/connect', slug ? { slug } : {}),
    slug ? 'Подключаю выбранный профиль…' : 'Подключаю VPN…',
  )
}

function dpiOnly(enable) {
  return run(
    'dpi',
    () => post('/api/router/dpi-only', { enabled: enable }),
    enable ? 'Включаю DPI без VPN…' : 'Режим DPI выключен',
  )
}

function disconnect() {
  return run('disconnect', () => post('/api/router/disconnect', {}), 'Шлюз выключен')
}

function saveSettings() {
  dirty.value = false
  return run(
    'save',
    () =>
      post('/api/router/config', {
        lanIf: form.value.lanIf,
        lanIp: form.value.lanIp,
        localIp: form.value.localIp,
        localDomain: form.value.localDomain,
        webProxyUser: form.value.webProxyUser,
        youtubeDpi: form.value.youtubeDpi,
        dpiEnabled: form.value.dpiEnabled,
        directDomains: directText.value,
      }),
    'Настройки применены',
  )
}

function toggleYoutube(value) {
  form.value.youtubeDpi = value
  return run(
    'youtube',
    () => post('/api/router/config', { youtubeDpi: value }),
    value ? 'YouTube через DPI' : 'YouTube DPI выключен',
  )
}

function toggleDpi(value) {
  form.value.dpiEnabled = value
  return run(
    'dpi-enabled',
    () => post('/api/router/config', { dpiEnabled: value }),
    value ? 'ByeDPI включён для VPN' : 'ByeDPI выключен для VPN',
  )
}

function selectStrategy(id) {
  return run(
    `strategy:${id}`,
    () => post('/api/router/strategies/select', { id }),
    `Стратегия: ${id}`,
  )
}

function refreshStrategies() {
  return run(
    'strategies-refresh',
    () => post('/api/router/strategies/refresh', {}),
    'Стратегии Zaprett обновлены',
  )
}

function autoStrategy() {
  return run(
    'strategies-auto',
    () => post('/api/router/strategies/auto', {}),
    'Авто-подбор стратегии завершён',
  )
}

function applyNow() {
  return run('apply', () => post('/api/router/apply', {}), 'Настройки применены')
}

async function toggleLogs() {
  logsOpen.value = !logsOpen.value
  if (!logsOpen.value) return
  try {
    const response = await fetch('/api/router/logs')
    const data = await response.json()
    logs.value = (data.lines || []).slice(-160).join('\n')
  } catch {
    logs.value = 'Не удалось загрузить логи'
  }
}

async function copy(value, label) {
  try {
    await navigator.clipboard.writeText(value)
    notify(`${label} скопирован`)
  } catch {
    notify('Не удалось скопировать', 'error')
  }
}

function strategyName(id) {
  return strategies.value.find((item) => item.id === id)?.name || id || '—'
}

function statusBadge(ok, text) {
  return { variant: ok ? 'success' : 'outline', text }
}
</script>

<template>
  <div v-if="!r" class="text-sm text-muted-foreground">Router-данные ещё не загружены</div>
  <div v-else class="space-y-4">
    <div class="grid items-start gap-4 lg:grid-cols-2">
      <div class="space-y-4">
        <Card title="Шлюз для локальной сети" description="Тот же профиль, что выбран в «Каналах», плюс прозрачный перехват LAN-трафика">
          <template #icon><Shield class="h-4 w-4" /></template>
          <div class="space-y-4">
            <div class="flex flex-wrap items-center gap-2">
              <Badge :variant="mode === 'vpn' ? 'success' : mode === 'dpi' ? 'warning' : 'outline'">
                {{ modeLabel() }}
              </Badge>
              <Badge :variant="statusBadge(runtime.gatewayActive, runtime.gatewayActive ? 'LAN-шлюз активен' : 'LAN-шлюз выключен').variant">
                {{ runtime.gatewayActive ? 'LAN-шлюз активен' : 'LAN-шлюз выключен' }}
              </Badge>
              <Badge :variant="statusBadge(runtime.xrayRunning, runtime.xrayRunning ? 'Xray запущен' : 'Xray остановлен').variant">
                {{ runtime.xrayRunning ? 'Xray запущен' : 'Xray остановлен' }}
              </Badge>
              <Badge :variant="statusBadge(runtime.byedpiRunning, runtime.byedpiRunning ? 'ByeDPI запущен' : 'ByeDPI остановлен').variant">
                {{ runtime.byedpiRunning ? 'ByeDPI запущен' : 'ByeDPI остановлен' }}
              </Badge>
              <Badge :variant="statusBadge(runtime.tgwsRunning, runtime.tgwsRunning ? 'Telegram прокси активен' : 'Telegram прокси выключен').variant">
                {{ runtime.tgwsRunning ? 'Telegram прокси активен' : 'Telegram прокси выключен' }}
              </Badge>
            </div>

            <div class="rounded-lg border bg-muted/30 p-3 text-sm">
              <div class="font-medium">Активный Xray-профиль</div>
              <div v-if="activeProfile" class="mt-1 text-muted-foreground">
                {{ activeProfile.name }} · {{ activeProfile.protocol }} {{ activeProfile.address }}:{{ activeProfile.port }}
              </div>
              <div v-else class="mt-1 text-muted-foreground">
                Не выбран — добавьте сервер на вкладке
                <RouterLink class="text-primary underline" to="/channels">Каналы</RouterLink>
                или подключите доступный профиль ниже.
              </div>
            </div>

            <div class="flex flex-wrap gap-2">
              <Button :loading="busy === 'connect'" @click="connect()">
                <Power class="h-3.5 w-3.5" />
                Включить VPN
              </Button>
              <Button
                variant="outline"
                :loading="busy === 'dpi'"
                :disabled="mode === 'dpi'"
                @click="dpiOnly(true)"
              >
                Включить DPI без VPN
              </Button>
              <Button
                variant="outline"
                :loading="busy === 'disconnect'"
                :disabled="mode === 'off'"
                @click="disconnect()"
              >
                Выключить
              </Button>
              <Button variant="ghost" :loading="busy === 'apply'" @click="applyNow">
                <RefreshCw class="h-3.5 w-3.5" />
                Применить
              </Button>
            </div>

            <p v-if="runtime.lastError" class="rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive">
              {{ runtime.lastError }}
            </p>
          </div>
        </Card>

        <Card title="Профили серверов" description="Список загружается из общего desktop-store (вкладка «Каналы»)">
          <template #icon><Globe class="h-4 w-4" /></template>
          <div class="max-h-80 space-y-2 overflow-auto pr-1">
            <div
              v-for="item in configs"
              :key="item.slug"
              class="flex flex-wrap items-center justify-between gap-2 rounded-lg border p-2.5"
            >
              <div class="min-w-0">
                <div class="flex items-center gap-2 text-sm font-medium">
                  <span class="truncate">{{ item.name }}</span>
                  <Badge v-if="item.active" variant="success">активен</Badge>
                  <Badge v-if="!item.valid" variant="destructive">невалиден</Badge>
                </div>
                <div class="text-xs text-muted-foreground">
                  {{ item.protocol }} · {{ item.address }}:{{ item.port }}
                </div>
              </div>
              <Button
                size="sm"
                :variant="item.active ? 'outline' : 'default'"
                :loading="busy === 'connect'"
                :disabled="!item.valid"
                @click="connect(item.slug)"
              >
                Подключить
              </Button>
            </div>
            <div v-if="!configs.length" class="text-sm text-muted-foreground">
              Профилей пока нет — добавьте ссылку или подписку на вкладке «Каналы».
            </div>
          </div>
        </Card>

        <Card title="Обход DPI" description="ByeDPI/ciadpi и стратегии Zaprett">
          <template #icon><Wifi class="h-4 w-4" /></template>
          <div class="space-y-4">
            <div class="flex items-center justify-between gap-3">
              <div>
                <div class="text-sm font-medium">YouTube через DPI</div>
                <div class="text-xs text-muted-foreground">Прямой путь для YouTube с fallback на VPN</div>
              </div>
              <Switch :model-value="!!settings.youtubeDpi" @update:model-value="toggleYoutube" />
            </div>
            <div class="flex items-center justify-between gap-3">
              <div>
                <div class="text-sm font-medium">ByeDPI в VPN-режиме</div>
                <div class="text-xs text-muted-foreground">Включает ciadpi для YouTube и прямых доменов</div>
              </div>
              <Switch :model-value="!!settings.dpiEnabled" @update:model-value="toggleDpi" />
            </div>
            <div class="space-y-2">
              <div class="flex items-center justify-between">
                <div class="text-sm font-medium">Стратегия</div>
                <div class="flex gap-2">
                  <Button size="sm" variant="outline" :loading="busy === 'strategies-refresh'" @click="refreshStrategies">
                    <RefreshCw class="h-3.5 w-3.5" />
                    Zaprett
                  </Button>
                  <Button size="sm" variant="outline" :loading="busy === 'strategies-auto'" @click="autoStrategy">
                    Авто-подбор
                  </Button>
                </div>
              </div>
              <div class="max-h-64 space-y-1.5 overflow-auto pr-1">
                <button
                  v-for="item in strategies"
                  :key="item.id"
                  type="button"
                  class="flex w-full items-center justify-between gap-2 rounded-md border px-2.5 py-2 text-left text-xs transition-colors hover:bg-accent"
                  :class="settings.dpiStrategy === item.id ? 'border-primary bg-primary/5' : ''"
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
              <p class="text-xs text-muted-foreground">Текущая: {{ settings.dpiStrategyName || strategyName(settings.dpiStrategy) }}</p>
            </div>
          </div>
        </Card>
      </div>

      <div class="space-y-4">
        <Card title="Локальный домен и Telegram" description="DNS-редирект LAN и страница добавления прокси">
          <template #icon><Globe class="h-4 w-4" /></template>
          <div class="space-y-3">
            <div class="grid gap-3 sm:grid-cols-2">
              <div class="space-y-1.5">
                <label class="text-xs font-medium text-muted-foreground">Локальный домен</label>
                <Input v-model="form.localDomain" @input="markDirty" />
              </div>
              <div class="space-y-1.5">
                <label class="text-xs font-medium text-muted-foreground">IP для домена</label>
                <Input v-model="form.localIp" placeholder="авто: .254" @input="markDirty" />
              </div>
              <div class="space-y-1.5">
                <label class="text-xs font-medium text-muted-foreground">LAN-интерфейс</label>
                <Input v-model="form.lanIf" @input="markDirty" />
              </div>
              <div class="space-y-1.5">
                <label class="text-xs font-medium text-muted-foreground">LAN IP роутера</label>
                <Input v-model="form.lanIp" @input="markDirty" />
              </div>
            </div>
            <div class="grid gap-2 text-sm">
              <div class="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/20 px-3 py-2">
                <span class="truncate">{{ r.localDomainUrl }}</span>
                <div class="flex gap-1.5">
                  <Button size="sm" variant="outline" @click="copy(r.localDomainUrl, 'Домен')">
                    <Copy class="h-3.5 w-3.5" />
                  </Button>
                  <a :href="r.localDomainUrl" target="_blank" rel="noopener">
                    <Button size="sm" variant="outline"><ArrowUpRight class="h-3.5 w-3.5" /></Button>
                  </a>
                </div>
              </div>
              <div class="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/20 px-3 py-2">
                <span class="truncate">{{ r.localDomainIpUrl }}</span>
                <div class="flex gap-1.5">
                  <Button size="sm" variant="outline" @click="copy(r.localDomainIpUrl, 'IP-адрес')">
                    <Copy class="h-3.5 w-3.5" />
                  </Button>
                  <a :href="r.localDomainIpUrl" target="_blank" rel="noopener">
                    <Button size="sm" variant="outline"><ArrowUpRight class="h-3.5 w-3.5" /></Button>
                  </a>
                </div>
              </div>
              <div class="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/20 px-3 py-2">
                <span class="min-w-0 truncate text-xs">{{ r.telegramLink }}</span>
                <Button size="sm" variant="outline" @click="copy(r.telegramLink, 'Telegram-ссылка')">
                  <Copy class="h-3.5 w-3.5" />
                </Button>
              </div>
            </div>
            <p class="text-xs text-muted-foreground">
              Telegram-прокси и его секрет настраиваются на вкладке
              <RouterLink class="text-primary underline" to="/telegram">Telegram</RouterLink>.
            </p>
          </div>
        </Card>

        <Card title="Прямые домены" description="Общий список «Напрямую» из desktop-store; в VPN-режиме идёт через ByeDPI">
          <div class="space-y-3">
            <textarea
              v-model="directText"
              rows="5"
              class="flex w-full rounded-md border border-input bg-background px-3 py-2 text-sm shadow-sm placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              placeholder="example.com&#10;gosuslugi.ru"
              @input="markDirty"
            />
            <div class="flex flex-wrap gap-2">
              <Button :loading="busy === 'save'" @click="saveSettings">
                <Save class="h-3.5 w-3.5" />
                Сохранить настройки
              </Button>
              <span v-if="dirty" class="self-center text-xs text-muted-foreground">Есть несохранённые изменения</span>
            </div>
          </div>
        </Card>

        <Card title="Web-прокси и Telegram Web" description="Доступ из локальной сети">
          <div class="space-y-3 text-sm">
            <div class="rounded-md border bg-muted/20 p-3">
              <div class="font-medium">HTTP/HTTPS прокси</div>
              <div class="mt-1 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
                <span class="text-muted-foreground">Адрес</span>
                <span>{{ r.webProxy.host }}:{{ r.webProxy.port }}</span>
                <span class="text-muted-foreground">Логин</span>
                <span>{{ r.webProxy.user }}</span>
                <span class="text-muted-foreground">Пароль</span>
                <span class="break-all font-mono">{{ r.webProxy.password }}</span>
              </div>
              <div class="mt-2 flex flex-wrap gap-2">
                <Button
                  size="sm"
                  variant="outline"
                  @click="copy(`${r.webProxy.user}:${r.webProxy.password}@${r.webProxy.host}:${r.webProxy.port}`, 'Адрес прокси')"
                >
                  <Copy class="h-3.5 w-3.5" />
                  Скопировать
                </Button>
                <div class="space-y-1.5">
                  <label class="text-xs font-medium text-muted-foreground">Логин web-proxy</label>
                  <Input v-model="form.webProxyUser" class="h-8 w-32" @input="markDirty" />
                </div>
              </div>
            </div>
            <div class="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/20 px-3 py-2">
              <span class="truncate">{{ r.webProxyUrl }}</span>
              <a :href="r.webProxyUrl" target="_blank" rel="noopener">
                <Button size="sm" variant="outline"><ArrowUpRight class="h-3.5 w-3.5" /></Button>
              </a>
            </div>
          </div>
        </Card>

        <Card title="Логи роутера" description="Последние строки manager.log">
          <template #icon><Terminal class="h-4 w-4" /></template>
          <div class="space-y-3">
            <Button size="sm" variant="outline" @click="toggleLogs">
              <RefreshCw class="h-3.5 w-3.5" />
              {{ logsOpen ? 'Обновить / скрыть' : 'Показать логи' }}
            </Button>
            <pre
              v-if="logsOpen"
              class="max-h-72 overflow-auto whitespace-pre-wrap rounded-md bg-muted p-3 text-xs leading-relaxed"
            >{{ logs || 'Логов пока нет' }}</pre>
          </div>
        </Card>
      </div>
    </div>
  </div>
</template>
