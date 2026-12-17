<script setup>
import { computed, onMounted, ref, watch } from 'vue'
import { Copy, ExternalLink, QrCode, RefreshCw, Send } from 'lucide-vue-next'
import { RouterLink } from 'vue-router'
import { notify } from '@/lib/store'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'

const props = defineProps({ s: { type: Object, required: true } })
const data = ref(null)
const loading = ref(true)
const error = ref('')

const domain = computed(() => data.value?.domainLabel || '')
const isRunning = computed(() => !!data.value?.running)

async function load() {
  loading.value = true
  error.value = ''
  try {
    const response = await fetch('/api/router/telegram-page')
    const body = await response.json().catch(() => ({}))
    if (!response.ok) throw new Error(body.error || `HTTP ${response.status}`)
    data.value = body
  } catch (e) {
    error.value = e.message || 'Не удалось загрузить страницу tg.lan'
  } finally {
    loading.value = false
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

watch(
  () => [
    props.s.telegram?.running,
    props.s.telegram?.port,
    props.s.telegram?.secretMasked,
    props.s.router?.settings?.localDomain,
  ],
  () => load(),
)

onMounted(load)
</script>

<template>
  <div class="mx-auto max-w-xl">
    <Card title="Страница tg.lan" description="Контент локального домена: добавление Telegram-прокси по QR.">
      <template #icon><QrCode class="h-4 w-4 text-primary" /></template>

      <div v-if="loading && !data" class="text-sm text-muted-foreground">Загружаю…</div>
      <div v-else-if="error" class="space-y-3 text-sm">
        <p class="rounded-md border border-destructive/40 bg-destructive/10 p-3 text-destructive">{{ error }}</p>
        <Button size="sm" variant="outline" @click="load">
          <RefreshCw class="h-3.5 w-3.5" />
          Повторить
        </Button>
      </div>
      <div v-else-if="data" class="space-y-4">
        <div class="flex flex-wrap items-center gap-2">
          <Badge :variant="isRunning ? 'success' : 'secondary'">
            {{ isRunning ? 'прокси работает' : 'прокси выключен' }}
          </Badge>
          <Badge variant="outline">{{ data.domain || 'без домена' }}</Badge>
          <span class="text-xs text-muted-foreground">
            Сервер: {{ data.host }}:{{ data.port }}
          </span>
        </div>

        <div
          v-if="!isRunning"
          class="space-y-3 rounded-lg border border-amber-500/30 bg-amber-500/10 p-4 text-sm text-amber-700 dark:text-amber-400"
        >
          <p>Telegram-прокси выключен или sidecar не запущен — QR и ссылка пока не работают.</p>
          <RouterLink to="/telegram">
            <Button size="sm" variant="outline">Открыть вкладку Telegram</Button>
          </RouterLink>
        </div>

        <template v-else>
          <div class="flex justify-center">
            <div
              v-if="data.qrSvg"
              class="tg-qr rounded-2xl bg-white p-3 shadow-sm"
              v-html="data.qrSvg"
            />
          </div>
          <p class="text-center text-sm text-muted-foreground">
            Отсканируйте QR камерой телефона или в Telegram. Устройство должно быть в этой же локальной сети.
          </p>

          <div class="flex flex-wrap items-center justify-center gap-2">
            <a :href="data.link">
              <Button size="sm">
                <Send class="h-3.5 w-3.5" />
                Открыть в Telegram
              </Button>
            </a>
            <Button size="sm" variant="outline" @click="copy(data.universalLink, 'Ссылка')">
              <Copy class="h-3.5 w-3.5" />
              Скопировать ссылку
            </Button>
            <a v-if="data.domainUrl || data.ipUrl" :href="data.domainUrl || data.ipUrl" target="_blank" rel="noopener">
              <Button size="sm" variant="outline">
                <ExternalLink class="h-3.5 w-3.5" />
                Открыть как страницу
              </Button>
            </a>
          </div>

          <div class="rounded-md border bg-muted/30 p-3">
            <div class="mb-1 text-xs font-medium text-muted-foreground">Ссылка добавления (t.me/proxy)</div>
            <code class="block break-all text-xs">{{ data.universalLink }}</code>
          </div>

          <div class="flex flex-wrap items-center gap-3 text-xs text-muted-foreground">
            <span v-if="data.domainUrl">
              Домен: <a class="text-primary hover:underline" :href="data.domainUrl" target="_blank" rel="noopener">{{ data.domainUrl }}</a>
            </span>
            <span>
              IP-адрес: <a class="text-primary hover:underline" :href="data.ipUrl" target="_blank" rel="noopener">{{ data.ipUrl }}</a>
            </span>
            <RouterLink to="/domains/local" class="text-primary hover:underline">
              Настроить домен
            </RouterLink>
            <RouterLink to="/telegram" class="text-primary hover:underline">
              Настройки Telegram
            </RouterLink>
          </div>
        </template>
      </div>
    </Card>
  </div>
</template>

<style scoped>
.tg-qr :deep(svg) {
  display: block;
  width: 240px;
  height: 240px;
}
</style>
