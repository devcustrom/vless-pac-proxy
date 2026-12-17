<script setup>
import { computed, ref, watch } from 'vue'
import { Copy, Globe, Network, RefreshCw, Save, Terminal } from 'lucide-vue-next'
import { notify, post } from '@/lib/store'
import Card from '@/components/ui/Card.vue'
import Button from '@/components/ui/Button.vue'
import Input from '@/components/ui/Input.vue'

const props = defineProps({ s: { type: Object, required: true } })
const r = computed(() => props.s?.router || null)
const settings = computed(() => r.value?.settings || {})
const busy = ref('')
const dirty = ref(false)
const logs = ref('')
const logsOpen = ref(false)
const form = ref({ lanIf: 'br-lan', lanIp: '192.168.2.1', localIp: '', webProxyUser: 'tg' })

function fill() {
  if (!r.value) return
  form.value = {
    lanIf: settings.value.lanIf || '',
    lanIp: settings.value.lanIp || '',
    localIp: settings.value.localIp || '',
    webProxyUser: r.value.webProxy?.user || '',
  }
  dirty.value = false
}

watch(
  () => [settings.value.lanIf, settings.value.lanIp, settings.value.localIp, r.value?.webProxy?.user],
  () => {
    if (!dirty.value) fill()
  },
  { immediate: true },
)

function markDirty() {
  dirty.value = true
}

async function save() {
  busy.value = 'save'
  dirty.value = false
  try {
    await post('/api/router/config', {
      lanIf: form.value.lanIf,
      lanIp: form.value.lanIp,
      localIp: form.value.localIp,
      webProxyUser: form.value.webProxyUser,
    })
    notify('Сетевые настройки роутера сохранены')
  } catch {
    dirty.value = true
  } finally {
    busy.value = ''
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

async function toggleLogs() {
  logsOpen.value = !logsOpen.value
  if (!logsOpen.value) return
  try {
    const response = await fetch('/api/router/logs')
    const data = await response.json()
    logs.value = (data.lines || []).slice(-200).join('\n')
  } catch {
    logs.value = 'Не удалось загрузить логи'
  }
}
</script>

<template>
  <div v-if="r" class="space-y-4">
    <Card title="Сеть роутера" description="LAN-интерфейс, адрес локальных доменов и alias .254">
      <template #icon><Network class="h-4 w-4 text-primary" /></template>
      <div class="space-y-3">
        <div class="grid gap-3 sm:grid-cols-2">
          <div class="space-y-1.5">
            <label class="text-xs font-medium text-muted-foreground">LAN-интерфейс</label>
            <Input v-model="form.lanIf" @input="markDirty" />
          </div>
          <div class="space-y-1.5">
            <label class="text-xs font-medium text-muted-foreground">LAN IP роутера</label>
            <Input v-model="form.lanIp" @input="markDirty" />
          </div>
          <div class="space-y-1.5 sm:col-span-2">
            <label class="text-xs font-medium text-muted-foreground">IP для локальных доменов (пусто = .254)</label>
            <Input v-model="form.localIp" placeholder="192.168.2.254" @input="markDirty" />
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <Button :loading="busy === 'save'" @click="save">
            <Save class="h-3.5 w-3.5" />
            Сохранить
          </Button>
          <span v-if="dirty" class="text-xs text-muted-foreground">Есть несохранённые изменения</span>
        </div>
      </div>
    </Card>

    <Card title="Web-прокси и Telegram Web" description="Доступ из локальной сети">
      <template #icon><Globe class="h-4 w-4 text-primary" /></template>
      <div class="space-y-3 text-sm">
        <div class="rounded-md border bg-muted/20 p-3">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="font-medium">HTTP/HTTPS прокси</div>
            <Button
              size="sm"
              variant="outline"
              @click="copy(`${r.webProxy.user}:${r.webProxy.password}@${r.webProxy.host}:${r.webProxy.port}`, 'Адрес прокси')"
            >
              <Copy class="h-3.5 w-3.5" />
              Скопировать
            </Button>
          </div>
          <div class="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
            <span class="text-muted-foreground">Адрес</span>
            <span>{{ r.webProxy.host }}:{{ r.webProxy.port }}</span>
            <span class="text-muted-foreground">Логин</span>
            <span>{{ r.webProxy.user }}</span>
            <span class="text-muted-foreground">Пароль</span>
            <span class="break-all font-mono">{{ r.webProxy.password }}</span>
          </div>
          <div class="mt-3 max-w-xs space-y-1.5">
            <label class="text-xs font-medium text-muted-foreground">Логин web-proxy</label>
            <Input v-model="form.webProxyUser" class="h-8" @input="markDirty" />
          </div>
        </div>
        <div class="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/20 px-3 py-2">
          <div class="min-w-0">
            <div class="text-xs text-muted-foreground">Telegram Web (локальное зеркало)</div>
            <span class="block truncate">{{ r.webProxyUrl }}</span>
          </div>
          <a :href="r.webProxyUrl" target="_blank" rel="noopener">
            <Button size="sm" variant="outline">Открыть</Button>
          </a>
        </div>
      </div>
    </Card>

    <Card title="Логи роутера" description="Последние строки manager.log">
      <template #icon><Terminal class="h-4 w-4 text-primary" /></template>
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
</template>
