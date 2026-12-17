<script setup>
import { onMounted, onUnmounted, reactive, ref } from 'vue'
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Globe,
  ListChecks,
  LogIn,
  Plus,
  Power,
  RefreshCw,
  Send,
  SlidersHorizontal,
  Terminal,
  Trash2,
} from 'lucide-vue-next'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'
import Switch from '@/components/ui/Switch.vue'
import Textarea from '@/components/ui/Textarea.vue'

const params = new URLSearchParams(window.location.search)
const token = ref(localStorage.getItem('wpr_token') || params.get('token') || '')
if (params.get('token')) localStorage.setItem('wpr_token', token.value)

const authed = ref(!!token.value)
const S = ref(null)
const logs = ref([])
const profileInput = ref('')
const subUrl = ref('')
const apiError = ref('')
const flash = reactive({ text: '', kind: 'ok' })
const busy = ref('')
let timer = null
let flashTimer = null
let formsFilled = false

const directText = ref('')
const youtubeDpi = ref(true)
const dpiEnabled = ref(true)
const telegramEnabled = ref(true)
const telegramPort = ref(1443)
const localDomain = ref('tg.lan')
const lanIp = ref('192.168.2.1')
const localIp = ref('')

const modeLabel = () => {
  const mode = S.value?.settings?.mode
  if (mode === 'vpn') return 'VPN'
  if (mode === 'dpi') return 'DPI без VPN'
  return 'выключен'
}

function notify(text, kind = 'ok') {
  flash.text = text
  flash.kind = kind
  clearTimeout(flashTimer)
  flashTimer = setTimeout(() => {
    if (flash.text === text) flash.text = ''
  }, 4500)
}

function authHeaders(extra = {}) {
  return {
    'Content-Type': 'application/json',
    ...(token.value ? { 'X-WP-Token': token.value } : {}),
    ...extra,
  }
}

async function api(path, opts = {}) {
  const response = await fetch(path, {
    ...opts,
    headers: authHeaders(opts.headers || {}),
  })
  const data = await response.json().catch(() => ({}))
  if (response.status === 401) {
    authed.value = false
    throw new Error('unauthorized')
  }
  if (!response.ok || data.error) throw new Error(data.error || `HTTP ${response.status}`)
  return data
}

async function getJson(path) {
  const response = await fetch(path, { headers: authHeaders() })
  const data = await response.json().catch(() => ({}))
  if (response.status === 401) {
    authed.value = false
    throw new Error('unauthorized')
  }
  if (!response.ok || data.error) throw new Error(data.error || `HTTP ${response.status}`)
  return data
}

function fillForms(force = false) {
  if (!S.value?.settings || (formsFilled && !force)) return
  const settings = S.value.settings
  directText.value = (settings.directDomains || []).join('\n')
  youtubeDpi.value = !!settings.youtubeDpi
  dpiEnabled.value = !!settings.dpiEnabled
  telegramEnabled.value = !!settings.telegramEnabled
  telegramPort.value = settings.telegramPort || 1443
  localDomain.value = settings.localDomain || 'tg.lan'
  lanIp.value = settings.lanIp || '192.168.2.1'
  localIp.value = settings.localIp || ''
  if (force) formsFilled = true
  else formsFilled = true
}

async function load() {
  if (!token.value) {
    authed.value = false
    return
  }
  try {
    const data = await getJson('/api/status')
    S.value = data
    authed.value = true
    apiError.value = ''
    fillForms(false)
  } catch (error) {
    if (error.message !== 'unauthorized') apiError.value = error.message
  }
}

async function doLogin() {
  const value = token.value.trim()
  if (!value) {
    apiError.value = 'Введите токен панели'
    return
  }
  try {
    const response = await fetch('/api/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ token: value }),
    })
    const data = await response.json().catch(() => ({}))
    if (!response.ok) throw new Error(data.error || 'Неверный токен')
    token.value = value
    localStorage.setItem('wpr_token', value)
    authed.value = true
    apiError.value = ''
    await load()
  } catch (error) {
    apiError.value = error.message
  }
}

async function act(fn, success) {
  try {
    apiError.value = ''
    const data = await fn()
    if (data && data.settings) {
      S.value = data
      fillForms(false)
    }
    if (success) notify(success)
    return data
  } catch (error) {
    if (error.message !== 'unauthorized') {
      apiError.value = error.message
      notify(error.message, 'error')
    }
    return null
  }
}

const addProfile = () =>
  act(async () => {
    const raw = profileInput.value.trim()
    if (!raw) throw new Error('Вставьте ссылку профиля')
    for (const line of raw.split('\n')) {
      const trimmed = line.trim()
      if (!trimmed) continue
      const data = await api('/api/profiles', {
        method: 'POST',
        body: JSON.stringify({ link: trimmed }),
      })
      if (data.settings) S.value = data
    }
    profileInput.value = ''
    return S.value
  }, 'Сервер добавлен')

const connectProfile = (id) =>
  act(async () => {
    const data = await api(`/api/profiles/${id}/connect`, { method: 'POST', body: '{}' })
    if (data.settings) S.value = data
    return data
  }, 'Профиль выбран')

const deleteProfile = (id) => {
  if (!confirm('Удалить профиль?')) return
  act(async () => {
    const data = await api(`/api/profiles/${id}`, { method: 'DELETE' })
    if (data.settings) S.value = data
    return data
  }, 'Профиль удалён')
}

const connectActive = () =>
  act(async () => {
    const data = await api('/api/connect', { method: 'POST', body: '{}' })
    if (data.settings) S.value = data
    return data
  }, 'Подключаю VPN…')

const disconnect = () =>
  act(async () => {
    const data = await api('/api/disconnect', { method: 'POST', body: '{}' })
    if (data.settings) S.value = data
    return data
  }, 'Отключено')

const toggleDpiOnly = () => {
  const enable = S.value?.settings?.mode !== 'dpi'
  return act(async () => {
    const data = await api('/api/dpi-only', {
      method: 'POST',
      body: JSON.stringify({ enabled: enable }),
    })
    if (data.settings) S.value = data
    return data
  }, enable ? 'Запускаю DPI без VPN…' : 'DPI-режим выключен')
}

const addSubscription = () =>
  act(async () => {
    const url = subUrl.value.trim()
    if (!url) throw new Error('Введите URL подписки')
    const data = await api('/api/subscriptions', {
      method: 'POST',
      body: JSON.stringify({ url }),
    })
    if (data.settings) S.value = data
    subUrl.value = ''
    return data
  }, 'Подписка добавлена')

const refreshSubscription = (id) =>
  act(async () => {
    const data = await api(`/api/subscriptions/${id}/refresh`, { method: 'POST', body: '{}' })
    if (data.settings) S.value = data
    return data
  }, 'Подписка обновлена')

const deleteSubscription = (id) => {
  if (!confirm('Удалить подписку и её профили?')) return
  act(async () => {
    const data = await api(`/api/subscriptions/${id}`, { method: 'DELETE' })
    if (data.settings) S.value = data
    return data
  }, 'Подписка удалена')
}

const saveSettings = () =>
  act(async () => {
    const payload = {
      directDomains: directText.value,
      youtubeDpi: youtubeDpi.value,
      dpiEnabled: dpiEnabled.value,
      telegramEnabled: telegramEnabled.value,
      telegramPort: parseInt(String(telegramPort.value || '1443'), 10),
      localDomain: String(localDomain.value || '').trim(),
      lanIp: String(lanIp.value || '').trim(),
      localIp: String(localIp.value || '').trim(),
    }
    const data = await api('/api/settings', {
      method: 'POST',
      body: JSON.stringify(payload),
    })
    if (data.settings) S.value = data
    fillForms(true)
    return data
  }, 'Настройки сохранены')

const rotateSecret = () => {
  if (!confirm('Сменить secret Telegram-прокси? Старая ссылка перестанет работать.')) return
  act(async () => {
    const data = await api('/api/telegram', {
      method: 'POST',
      body: JSON.stringify({ rotate_secret: true }),
    })
    if (data.settings) S.value = data
    return data
  }, 'Secret изменён')
}

const refreshStrategies = async () => {
  busy.value = 'refresh'
  try {
    await act(async () => {
      const data = await api('/api/strategies/refresh', { method: 'POST', body: '{}' })
      if (data.settings) S.value = data
      return data
    }, 'Список стратегий обновлён')
  } finally {
    busy.value = ''
  }
}

const autoStrategy = async () => {
  busy.value = 'auto'
  try {
    await act(async () => {
      const data = await api('/api/strategies/auto', { method: 'POST', body: '{}' })
      if (data.settings) S.value = data
      return data
    }, 'Лучшая стратегия выбрана')
  } finally {
    busy.value = ''
  }
}

const selectStrategy = (id) =>
  act(async () => {
    const data = await api('/api/strategies/select', {
      method: 'POST',
      body: JSON.stringify({ id }),
    })
    if (data.settings) S.value = data
    return data
  }, 'Стратегия выбрана')

const loadLogs = async () => {
  try {
    const data = await getJson('/api/logs')
    logs.value = data.lines || []
  } catch {
    /* ignore */
  }
}

const refresh = async () => {
  busy.value = 'refresh-status'
  try {
    await load()
  } finally {
    busy.value = ''
  }
}

onMounted(() => {
  load()
  loadLogs()
  timer = setInterval(() => {
    if (!document.hidden) load()
  }, 5000)
})
onUnmounted(() => {
  if (timer) clearInterval(timer)
  if (flashTimer) clearTimeout(flashTimer)
})
</script>

<template>
  <div class="min-h-screen bg-muted/30">
    <div v-if="!authed" class="mx-auto flex min-h-screen max-w-md items-center px-4">
      <Card class="w-full" title="Wireproxy Router" description="Введите токен панели. Он находится в /opt/wireproxy-router/panel-token и печатается установщиком.">
        <template #icon>
          <LogIn class="h-4 w-4 text-primary" />
        </template>
        <form class="space-y-3" @submit.prevent="doLogin">
          <Input v-model="token" placeholder="Токен панели" autocomplete="off" />
          <p v-if="apiError" class="text-sm text-destructive">{{ apiError }}</p>
          <Button type="submit" class="w-full">Войти</Button>
        </form>
      </Card>
    </div>

    <template v-else>
      <header class="sticky top-0 z-10 border-b bg-background/85 backdrop-blur">
        <div class="container flex flex-wrap items-center gap-3 py-3">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl bg-primary text-primary-foreground">
            <Activity class="h-5 w-5" />
          </div>
          <div class="min-w-0">
            <h1 class="text-lg font-semibold leading-tight">Wireproxy Router</h1>
            <p class="text-xs text-muted-foreground">
              NanoPi · версия {{ S?.version || '—' }} · режим: {{ modeLabel() }}
            </p>
          </div>
          <div class="ml-auto flex flex-wrap items-center gap-2">
            <Badge v-if="S?.runtime?.xrayRunning" variant="success">Xray</Badge>
            <Badge v-if="S?.runtime?.byedpiRunning" variant="success">ByeDPI :{{ S.runtime.byedpiPort }}</Badge>
            <Badge v-if="S?.runtime?.gatewayActive" variant="success">LAN gateway</Badge>
            <Badge v-if="S?.runtime?.tgwsRunning" variant="success">Telegram :{{ S.runtime.tgwsPort }}</Badge>
            <Button variant="outline" size="sm" :loading="busy === 'refresh-status'" @click="refresh">
              <RefreshCw class="h-3.5 w-3.5" />
              Обновить
            </Button>
          </div>
        </div>
      </header>

      <main class="container space-y-4 py-5">
        <div
          v-if="flash.text"
          class="rounded-xl border px-4 py-3 text-sm"
          :class="flash.kind === 'error'
            ? 'border-destructive/40 bg-destructive/10 text-destructive'
            : 'border-success/40 bg-success/10 text-success'"
        >
          {{ flash.text }}
        </div>
        <div v-if="apiError" class="rounded-xl border border-destructive/40 bg-destructive/10 px-4 py-3 text-sm text-destructive">
          <span class="inline-flex items-center gap-2"><AlertTriangle class="h-4 w-4" /> {{ apiError }}</span>
        </div>

        <div v-if="S" class="grid items-start gap-4 lg:grid-cols-2">
          <div class="space-y-4">
            <Card title="Подключение" description="Управление прозрачным LAN-шлюзом, DPI и состоянием сервисов.">
              <template #icon>
                <Power class="h-4 w-4 text-primary" />
              </template>
              <div class="space-y-4">
                <div class="flex flex-wrap items-center gap-2 text-sm">
                  <Badge :variant="S.runtime?.gatewayActive ? 'success' : 'secondary'">
                    {{ S.runtime?.gatewayActive ? 'Шлюз активен' : 'Шлюз выключен' }}
                  </Badge>
                  <Badge :variant="S.runtime?.xrayRunning ? 'success' : 'secondary'">
                    Xray: {{ S.runtime?.xrayRunning ? 'работает' : 'выкл' }}
                  </Badge>
                  <Badge :variant="S.runtime?.byedpiRunning ? 'success' : 'secondary'">
                    ByeDPI: {{ S.runtime?.byedpiRunning ? ':' + S.runtime.byedpiPort : 'выкл' }}
                  </Badge>
                  <Badge :variant="S.runtime?.tgwsRunning ? 'success' : 'secondary'">
                    Telegram: {{ S.runtime?.tgwsRunning ? ':' + S.runtime.tgwsPort : 'выкл' }}
                  </Badge>
                </div>
                <p class="text-xs text-muted-foreground">
                  Активный профиль:
                  <b>{{ (S.profiles || []).find((p) => p.id === S.settings?.activeProfile)?.name || 'не выбран' }}</b>
                  · LAN: {{ S.settings?.lanIp }} ({{ S.settings?.lanIf }}) · локальный IP: {{ S.settings?.localIp }}
                </p>
                <p v-if="S.runtime?.lastError" class="text-sm text-destructive">{{ S.runtime.lastError }}</p>
                <div class="flex flex-wrap gap-2">
                  <Button
                    :disabled="!S.settings?.activeProfile || S.settings?.mode === 'vpn'"
                    :loading="busy === 'connect'"
                    @click="connectActive"
                  >
                    <Power class="h-3.5 w-3.5" /> Подключить
                  </Button>
                  <Button variant="outline" :disabled="S.settings?.mode === 'off'" @click="disconnect">
                    Отключить
                  </Button>
                  <Button variant="outline" @click="toggleDpiOnly">
                    <SlidersHorizontal class="h-3.5 w-3.5" />
                    {{ S.settings?.mode === 'dpi' ? 'Выключить DPI без VPN' : 'Включить DPI без VPN' }}
                  </Button>
                </div>
                <div class="grid gap-2 text-xs text-muted-foreground">
                  <div>
                    Локальный домен Telegram:
                    <a :href="S.localDomainUrl" target="_blank" class="break-all text-primary hover:underline">{{ S.localDomainUrl }}</a>
                    · запасная ссылка по IP:
                    <a :href="S.localDomainIpUrl" target="_blank" class="break-all text-primary hover:underline">{{ S.localDomainIpUrl }}</a>
                  </div>
                  <div>
                    Telegram Web на роутере:
                    <a :href="S.webProxyUrl" target="_blank" class="break-all text-primary hover:underline">{{ S.webProxyUrl }}</a>
                  </div>
                  <div v-if="S.webProxy">
                    HTTP/HTTPS web-proxy: <code class="rounded bg-muted px-1.5 py-0.5">{{ S.webProxy.host }}:{{ S.webProxy.port }}</code>
                    · логин: <code class="rounded bg-muted px-1.5 py-0.5">{{ S.webProxy.user }}</code>
                    · пароль: <code class="rounded bg-muted px-1.5 py-0.5">{{ S.webProxy.password }}</code>
                  </div>
                  <div>
                    Telegram-ссылка:
                    <code class="block break-all rounded bg-muted px-1.5 py-0.5">{{ S.telegramLink }}</code>
                  </div>
                </div>
              </div>
            </Card>

            <Card title="Серверы и подписки" description="Ссылки VLESS/VMess/Trojan/Shadowsocks, WireGuard-конфиги и URL подписок.">
              <template #icon>
                <ListChecks class="h-4 w-4 text-primary" />
              </template>
              <div class="space-y-4">
                <div class="space-y-2">
                  <Textarea v-model="profileInput" placeholder="vless://… / vmess://… / trojan://… / ss://… / WireGuard [Interface]…" />
                  <Button @click="addProfile">
                    <Plus class="h-3.5 w-3.5" /> Добавить сервер
                  </Button>
                </div>
                <ul v-if="(S.profiles || []).length" class="divide-y rounded-lg border">
                  <li v-for="p in S.profiles" :key="p.id" class="flex flex-wrap items-center gap-2 px-3 py-2 text-sm">
                    <input
                      type="radio"
                      name="active-profile"
                      class="h-4 w-4"
                      :checked="p.id === S.settings?.activeProfile"
                      @change="connectProfile(p.id)"
                    />
                    <div class="min-w-0 flex-1">
                      <div class="flex flex-wrap items-center gap-2">
                        <span class="font-medium">{{ p.name }}</span>
                        <Badge variant="outline">{{ p.protocol }}</Badge>
                        <Badge v-if="p.id === S.settings?.activeProfile && S.settings?.mode === 'vpn'" variant="success">подключено</Badge>
                      </div>
                      <div class="break-all text-xs text-muted-foreground">
                        {{ p.address }}:{{ p.port }}<span v-if="p.sourceId"> · подписка #{{ p.sourceId }}</span>
                      </div>
                    </div>
                    <Button size="sm" variant="outline" @click="connectProfile(p.id)">Подключить</Button>
                    <Button size="sm" variant="destructive" @click="deleteProfile(p.id)">
                      <Trash2 class="h-3.5 w-3.5" />
                    </Button>
                  </li>
                </ul>
                <p v-else class="text-sm text-muted-foreground">Профилей пока нет.</p>

                <div class="space-y-2 border-t pt-4">
                  <div class="text-xs text-muted-foreground">Подписка (URL со списком ссылок)</div>
                  <div class="flex gap-2">
                    <Input v-model="subUrl" placeholder="https://…/subscription" />
                    <Button @click="addSubscription">Добавить</Button>
                  </div>
                  <ul v-if="(S.subscriptions || []).length" class="divide-y rounded-lg border">
                    <li v-for="sub in S.subscriptions" :key="sub.id" class="flex flex-wrap items-center gap-2 px-3 py-2 text-sm">
                      <div class="min-w-0 flex-1">
                        <div class="font-medium">{{ sub.name }}</div>
                        <div class="break-all text-xs text-muted-foreground">{{ sub.url }}</div>
                        <div class="text-xs" :class="sub.lastError ? 'text-destructive' : 'text-muted-foreground'">
                          {{ sub.lastError ? 'ошибка: ' + sub.lastError : (sub.updatedAt ? 'обновлено ' + new Date(sub.updatedAt * 1000).toLocaleString('ru-RU') : 'ещё не обновлялась') }}
                        </div>
                      </div>
                      <Button size="sm" variant="outline" @click="refreshSubscription(sub.id)">Обновить</Button>
                      <Button size="sm" variant="destructive" @click="deleteSubscription(sub.id)">
                        <Trash2 class="h-3.5 w-3.5" />
                      </Button>
                    </li>
                  </ul>
                  <p v-else class="text-sm text-muted-foreground">Подписок нет.</p>
                </div>
              </div>
            </Card>
          </div>

          <div class="space-y-4">
            <Card title="DPI и маршруты" description="ByeDPI-обход для YouTube и выбранных доменов, а также стратегии из Zaprett.">
              <template #icon>
                <Globe class="h-4 w-4 text-primary" />
              </template>
              <div class="space-y-4">
                <label class="flex items-center justify-between gap-3 text-sm">
                  <span>YouTube и googlevideo через ByeDPI</span>
                  <Switch v-model="youtubeDpi" />
                </label>
                <label class="flex items-center justify-between gap-3 text-sm">
                  <span>Обход DPI включён</span>
                  <Switch v-model="dpiEnabled" />
                </label>
                <div class="space-y-1">
                  <div class="text-xs text-muted-foreground">Домены напрямую (по одному в строке)</div>
                  <Textarea v-model="directText" placeholder="example.com&#10;youtube.com" />
                </div>
                <Button @click="saveSettings">
                  <CheckCircle2 class="h-3.5 w-3.5" /> Сохранить настройки
                </Button>
                <div class="space-y-2 border-t pt-4">
                  <div class="text-xs text-muted-foreground">
                    Стратегия ByeDPI: <b>{{ S.settings?.dpiStrategyName }}</b>
                    <span class="ml-1 opacity-70">({{ S.settings?.dpiStrategy }})</span>
                  </div>
                  <div class="flex flex-wrap gap-2">
                    <Button size="sm" variant="outline" :loading="busy === 'refresh'" @click="refreshStrategies">
                      <RefreshCw class="h-3.5 w-3.5" /> Обновить из Zaprett
                    </Button>
                    <Button size="sm" variant="outline" :loading="busy === 'auto'" @click="autoStrategy">
                      <Activity class="h-3.5 w-3.5" /> Подобрать лучшую
                    </Button>
                  </div>
                  <ul class="max-h-72 divide-y overflow-auto rounded-lg border scrollbar-thin">
                    <li v-for="st in S.strategies || []" :key="st.id" class="flex items-center gap-2 px-3 py-2 text-sm">
                      <input
                        type="radio"
                        name="dpi-strategy"
                        class="h-4 w-4"
                        :checked="st.id === S.settings?.dpiStrategy"
                        @change="selectStrategy(st.id)"
                      />
                      <div class="min-w-0 flex-1">
                        <div class="font-medium">{{ st.name }}</div>
                        <div class="break-all text-xs text-muted-foreground">{{ st.args }}</div>
                      </div>
                      <Badge v-if="st.latencyMs != null" variant="success">{{ st.latencyMs }} мс</Badge>
                      <Badge v-else-if="st.available === false" variant="destructive">не работает</Badge>
                      <Badge v-else variant="secondary">—</Badge>
                    </li>
                  </ul>
                </div>
              </div>
            </Card>

            <Card title="Telegram-прокси и локальный домен" description="MTProto-прокси на NanoPi, ссылка и локальный домен для добавления прокси.">
              <template #icon>
                <Send class="h-4 w-4 text-primary" />
              </template>
              <div class="space-y-4">
                <label class="flex items-center justify-between gap-3 text-sm">
                  <span>Запускать Telegram-прокси на NanoPi</span>
                  <Switch v-model="telegramEnabled" />
                </label>
                <div class="grid gap-3 sm:grid-cols-2">
                  <div class="space-y-1">
                    <div class="text-xs text-muted-foreground">Порт</div>
                    <Input v-model="telegramPort" type="number" />
                  </div>
                  <div class="space-y-1">
                    <div class="text-xs text-muted-foreground">Локальный домен</div>
                    <Input v-model="localDomain" placeholder="tg.lan" />
                  </div>
                  <div class="space-y-1">
                    <div class="text-xs text-muted-foreground">LAN IP роутера</div>
                    <Input v-model="lanIp" placeholder="192.168.2.1" />
                  </div>
                  <div class="space-y-1">
                    <div class="text-xs text-muted-foreground">IP для локального домена</div>
                    <Input v-model="localIp" placeholder="192.168.2.254" />
                  </div>
                </div>
                <div class="flex flex-wrap gap-2">
                  <Button @click="saveSettings">
                    <CheckCircle2 class="h-3.5 w-3.5" /> Сохранить Telegram
                  </Button>
                  <Button variant="outline" @click="rotateSecret">
                    <RefreshCw class="h-3.5 w-3.5" /> Сменить secret
                  </Button>
                </div>
                <p class="text-xs text-muted-foreground">
                  При переходе на локальный домен открывается страница с кнопкой «Добавить прокси в Telegram». Нужен включённый Telegram-прокси.
                </p>
              </div>
            </Card>

            <Card title="Логи" description="Последние сообщения Wireproxy Router.">
              <template #icon>
                <Terminal class="h-4 w-4 text-primary" />
              </template>
              <div class="space-y-2">
                <Button size="sm" variant="outline" @click="loadLogs">
                  <RefreshCw class="h-3.5 w-3.5" /> Обновить логи
                </Button>
                <pre class="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-lg border bg-muted/40 p-3 text-xs">{{ (logs || []).slice(-150).join('\n') || 'Логов пока нет.' }}</pre>
              </div>
            </Card>
          </div>
        </div>

        <div v-else class="py-20 text-center text-sm text-muted-foreground">
          Загружаю состояние…
        </div>
      </main>
    </template>
  </div>
</template>
