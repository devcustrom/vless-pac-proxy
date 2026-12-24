<script setup>
import { computed, reactive, ref } from 'vue'
import { CheckCircle2, FileUp, Network, Plus, RefreshCw, Square, Trash2 } from 'lucide-vue-next'
import { api, notify } from '@/lib/store'
import { useActionMutation, useOpenVpnConfigsQuery } from '@/lib/queries'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'
import Input from '@/components/ui/Input.vue'
import Label from '@/components/ui/Label.vue'
import Textarea from '@/components/ui/Textarea.vue'

defineProps({ s: { type: Object, required: true } })

const query = useOpenVpnConfigsQuery()
const profiles = computed(() => query.data.value?.profiles || [])
const loading = computed(() => query.isLoading.value)
const loadError = computed(() => query.error.value?.message || '')

const keys = [['status'], ['openvpn-configs']]
const addAction = useActionMutation((payload) => api('/api/openvpn/configs', { action: 'add', ...payload }), keys)
const updateAction = useActionMutation((payload) => api('/api/openvpn/configs', { action: 'update', ...payload }), keys)
const removeAction = useActionMutation((slug) => api('/api/openvpn/configs', { action: 'remove', slug }), keys)
const startAction = useActionMutation((slug) => api('/api/openvpn/configs', { action: 'start', slug }), keys)
const stopAction = useActionMutation((slug) => api('/api/openvpn/configs', { action: 'stop', slug }), keys)
const restartAction = useActionMutation((slug) => api('/api/openvpn/configs', { action: 'restart', slug }), keys)

const addOpen = ref(false)
const adding = computed(() => addAction.isLoading.value)
const busy = reactive({})
const form = reactive({
  name: '',
  config: '',
  resources: '',
  enabled: true,
})

function parseList(text) {
  return String(text || '')
    .split(/[\n,]+/)
    .map((v) => v.trim())
    .filter(Boolean)
}

function resetForm() {
  form.name = ''
  form.config = ''
  form.resources = ''
  form.enabled = true
}

async function pickFile(event) {
  const file = event.target.files?.[0]
  if (!file) return
  form.config = await file.text()
  if (!form.name.trim()) form.name = file.name.replace(/\.(ovpn|conf|txt)$/i, '')
  event.target.value = ''
  notify('Файл загружен — проверьте ресурсы и нажмите «Добавить»')
}

async function addProfile() {
  try {
    await addAction.mutateAsync({
      name: form.name,
      config: form.config,
      resources: parseList(form.resources),
      enabled: form.enabled,
    })
    resetForm()
    addOpen.value = false
    notify('OpenVPN-профиль добавлен')
  } catch {
    /* тост показан */
  }
}

async function run(action, slug, okText) {
  busy[slug] = action
  try {
    if (action === 'start') await startAction.mutateAsync(slug)
    if (action === 'stop') await stopAction.mutateAsync(slug)
    if (action === 'restart') await restartAction.mutateAsync(slug)
    if (action === 'remove') await removeAction.mutateAsync(slug)
    notify(okText)
  } catch {
    /* тост показан */
  } finally {
    delete busy[slug]
  }
}

async function removeProfile(item) {
  if (!confirm(`Удалить OpenVPN-профиль «${item.name}»?`)) return
  await run('remove', item.slug, 'Профиль удалён')
}

function resourceLabel(item) {
  return (item.resources || []).map((r) => r.value || r).join(', ') || '—'
}

function dnsLabel(item) {
  return (item.dns || []).join(', ') || '—'
}
</script>

<template>
  <Card>
    <template #header>
      <div class="flex min-w-0 items-start gap-3">
        <span class="mt-0.5 rounded-md border border-border/70 bg-muted/30 p-2 text-muted-foreground">
          <Network :size="16" />
        </span>
        <div class="min-w-0">
          <div class="text-[15px] font-semibold">OpenVPN (ресурсы организаций)</div>
          <div class="mt-1 text-xs text-muted-foreground">
            Несколько профилей одновременно. Каждый профиль получает только свои CIDR/ресурсы (без общего default-route).
          </div>
        </div>
      </div>
      <div class="flex items-center gap-2">
        <Badge :variant="s.plugins?.openvpn ? 'success' : 'outline'">
          {{ s.plugins?.openvpn ? 'плагин включён' : 'плагин выключен' }}
        </Badge>
        <Button size="sm" :disabled="!s.plugins?.openvpn" @click="addOpen = true">
          <Plus :size="14" />
          Добавить
        </Button>
      </div>
    </template>

    <div v-if="!s.plugins?.openvpn" class="rounded-lg border border-border/70 bg-muted/20 px-3 py-2 text-sm text-muted-foreground">
      Включите плагин OpenVPN в Настройках → Плагины, затем добавьте .ovpn-конфиги организаций.
    </div>

    <div v-else-if="loading" class="text-sm text-muted-foreground">Загрузка профилей…</div>
    <div v-else-if="loadError" class="rounded-lg border border-destructive/30 bg-destructive/5 px-3 py-2 text-sm text-destructive">{{ loadError }}</div>

    <div v-else-if="profiles.length" class="space-y-2">
      <div
        v-for="item in profiles"
        :key="item.slug"
        class="rounded-lg border border-border/70 bg-background/60 px-3 py-3"
      >
        <div class="flex flex-wrap items-start justify-between gap-3">
          <div class="min-w-0">
            <div class="flex flex-wrap items-center gap-2">
              <div class="font-medium">{{ item.name }}</div>
              <Badge :variant="item.running ? 'success' : item.enabled ? 'warning' : 'outline'">
                {{ item.running ? 'подключён' : item.enabled ? 'включён' : 'выключен' }}
              </Badge>
            </div>
            <div class="mt-1 text-xs text-muted-foreground">Ресурсы: {{ resourceLabel(item) }}</div>
            <div class="mt-1 text-xs text-muted-foreground">DNS из конфига (инфо): {{ dnsLabel(item) }}</div>
            <div v-if="item.remoteHosts?.length" class="mt-1 text-xs text-muted-foreground">Remote: {{ item.remoteHosts.join(', ') }}</div>
            <div v-if="item.lastError" class="mt-2 rounded-md border border-destructive/30 bg-destructive/5 px-2 py-1 text-xs text-destructive">
              {{ item.lastError }}
            </div>
            <div v-for="w in (item.warnings || [])" :key="w" class="mt-2 text-xs text-amber-700 dark:text-amber-400">
              {{ w }}
            </div>
          </div>
          <div class="flex flex-wrap items-center gap-2">
            <Button v-if="!item.enabled || !item.running" size="sm" variant="outline" :disabled="!!busy[item.slug]" @click="run('start', item.slug, 'OpenVPN запущен')">
              <CheckCircle2 :size="14" />
              Запустить
            </Button>
            <Button v-if="item.running || item.enabled" size="sm" variant="outline" :disabled="!!busy[item.slug]" @click="run('stop', item.slug, 'OpenVPN остановлен')">
              <Square :size="14" />
              Остановить
            </Button>
            <Button size="sm" variant="ghost" :disabled="!!busy[item.slug]" @click="run('restart', item.slug, 'OpenVPN перезапущен')">
              <RefreshCw :size="14" />
            </Button>
            <Button size="sm" variant="ghost" class="text-destructive hover:text-destructive" :disabled="!!busy[item.slug]" @click="removeProfile(item)">
              <Trash2 :size="14" />
            </Button>
          </div>
        </div>
      </div>
    </div>

    <div v-else class="rounded-lg border border-dashed border-border/80 px-3 py-4 text-sm text-muted-foreground">
      Профилей пока нет. Добавьте .ovpn от организации и укажите CIDR/хосты, которые должны идти через этот туннель.
    </div>

        <Dialog :open="addOpen" title="Добавить OpenVPN-профиль" description="Конфиг хранится локально. Wireproxy запустит OpenVPN сам и применит только указанные ресурсы (без default-route)." @close="addOpen = false">
      <div class="space-y-3">
        <div class="space-y-1.5">
          <Label for="ovpn-name">Название</Label>
          <Input id="ovpn-name" v-model="form.name" placeholder="Организация / GitLab" />
        </div>
        <div class="space-y-1.5">
          <Label for="ovpn-config">Конфиг .ovpn</Label>
          <Textarea id="ovpn-config" v-model="form.config" rows="10" class="font-mono text-[12px]" placeholder="Вставьте содержимое .ovpn" />
          <label class="inline-flex cursor-pointer items-center gap-2 text-xs text-muted-foreground hover:text-foreground">
            <FileUp :size="14" />
            <span>Загрузить файл .ovpn</span>
            <input type="file" accept=".ovpn,.conf,.txt,text/plain" class="hidden" @change="pickFile" />
          </label>
        </div>
        <div class="space-y-1.5">
          <Label for="ovpn-resources">Ресурсы (CIDR/хосты), по одному в строке</Label>
          <Textarea id="ovpn-resources" v-model="form.resources" rows="4" class="font-mono text-[12px]" placeholder="10.10.0.0/24&#10;83.166.236.92/32&#10;gitlab.internal.example.com" />
          <div class="text-xs text-muted-foreground">Только эти ресурсы будут направлены в этот туннель. Это предотвращает конфликты между двумя OpenVPN.</div>
        </div>
        <label class="flex items-center gap-2 text-sm">
          <input v-model="form.enabled" type="checkbox" class="h-4 w-4 rounded border-border" />
          Включить профиль после добавления
        </label>
      </div>
      <template #footer>
        <Button variant="outline" @click="addOpen = false">Отмена</Button>
        <Button :disabled="adding || !form.name.trim() || !form.config.trim()" @click="addProfile">
          {{ adding ? 'Добавление…' : 'Добавить' }}
        </Button>
      </template>
    </Dialog>
  </Card>
</template>
