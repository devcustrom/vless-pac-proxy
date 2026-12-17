<script setup>
import { computed, reactive, ref } from 'vue'
import { ExternalLink, Globe, LockKeyhole, Pencil, Plus, ShieldCheck, Trash2 } from 'lucide-vue-next'
import { api, installCerts, notify, post } from '@/lib/store'
import { useActionMutation } from '@/lib/queries'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'
import DomainAddForm from '@/components/DomainAddForm.vue'
import OverflowMenu from '@/components/ui/OverflowMenu.vue'

const props = defineProps({ s: { type: Object, required: true } })
const routerMode = !!window.__WPC_ROUTER__
const httpHref = (domain) => routerMode ? `http://${domain}` : `http://${domain}${httpPort()}`

const probes = reactive({})
const certBusy = ref(false)
const applyBusy = ref(false)
const editBusy = ref(false)
const removing = ref('')
const probing = ref('')
const addOpen = ref(false)
const addAction = useActionMutation(
  async (input) => api('/api/local-domains', { action: 'add', ...input }),
  [['status']],
)
const addLoading = computed(() => addAction.isLoading.value)

async function install() {
  certBusy.value = true
  try {
    await installCerts()
  } finally {
    certBusy.value = false
  }
}

async function applyHosts() {
  applyBusy.value = true
  try {
    await api('/api/local-domains/hosts/apply', {})
    notify('Подтвердите UAC/пароль — hosts будут обновлены')
  } catch (error) {
    notify(error.message, 'error')
  } finally {
    applyBusy.value = false
  }
}

async function editHosts() {
  editBusy.value = true
  try {
    await api('/api/local-domains/hosts/edit', {})
    notify('Открыт редактор hosts (подтвердите UAC/пароль)')
  } catch (error) {
    notify(error.message, 'error')
  } finally {
    editBusy.value = false
  }
}

const lp = () => props.s.localProxy || {}
const httpPort = () => (lp().port === 80 ? '' : `:${lp().port}`)
const httpsPort = () => (lp().httpsPort === 443 ? '' : `:${lp().httpsPort}`)
const isMac = () => String(lp().hostsScript || '').endsWith('.command')

async function addDomain(output) {
  try {
    await addAction.mutateAsync({ domain: output.domain, port: output.port })
    addOpen.value = false
    notify(`Домен добавлен: http://${output.domain}${httpPort()}`)
    return true
  } catch {
    /* тост уже показан */
    return false
  }
}

async function removeDomain(name) {
  if (!confirm(`Удалить локальный домен ${name}?`)) return
  removing.value = name
  try {
    await post('/api/local-domains', { action: 'remove', domain: name })
    delete probes[name]
    notify('Домен убран')
  } catch {
    /* тост уже показан */
  } finally {
    removing.value = ''
  }
}

async function probe(name) {
  probing.value = name
  try {
    const result = await api('/api/local-domains/probe', { domain: name })
    probes[name] = result
  } catch (error) {
    probes[name] = { status: 0, error: error.message }
  } finally {
    probing.value = ''
  }
}
</script>

<template>
  <Card
    title="Локальные домены"
    :description="routerMode
      ? 'Домены локальной сети → порты на роутере. HTTP по порту 80, без CA и hosts.'
      : 'Домен → локальный порт, HTTP/HTTPS через свой CA. WebSocket поддерживается.'"
  >
    <template #icon>
      <Globe class="h-4 w-4 text-primary" />
    </template>

    <div class="space-y-3">
      <div
        v-if="!s.plugins?.localDomains"
        class="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-600 dark:text-amber-400"
      >
        Плагин выключен: слушатели остановлены. Включите его во вкладке
        «Настройки» → «Плагины».
      </div>

      <div class="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        <Badge variant="outline">HTTP :{{ lp().port ?? '—' }}</Badge>
        <template v-if="!routerMode">
          <Badge variant="outline">HTTPS :{{ lp().httpsPort ?? '—' }}</Badge>
          <Badge :variant="s.caTrusted ? 'success' : 'secondary'">
            {{ s.caTrusted ? 'CA доверенный' : 'CA не установлен' }}
          </Badge>
          <Button
            v-if="!s.caTrusted"
            size="sm"
            variant="outline"
            :loading="certBusy"
            @click="install"
          >
            <LockKeyhole class="h-3.5 w-3.5" />
            Установить сертификаты
          </Button>
        </template>
        <Button
          size="sm"
          class="ml-auto"
          :disabled="!s.plugins?.localDomains"
          @click="addOpen = true"
        >
          <Plus class="h-3.5 w-3.5" />
          Добавить домен
        </Button>
      </div>

      <div v-if="lp().error || (!routerMode && lp().httpsError)" class="space-y-1 text-xs text-destructive">
        <div v-if="lp().error">http: {{ lp().error }}</div>
        <div v-if="!routerMode && lp().httpsError">https: {{ lp().httpsError }}</div>
      </div>

      <ul v-if="lp().domains?.length" class="divide-y rounded-lg border">
        <li v-for="item in lp().domains" :key="item.domain" class="px-3 py-2">
          <div class="flex flex-wrap items-center gap-2">
            <div class="min-w-0 flex-1">
              <div class="flex flex-wrap items-center gap-2 text-sm">
                <a
                  :href="httpHref(item.domain)"
                  target="_blank"
                  rel="noopener"
                  class="inline-flex items-center gap-1 font-medium hover:underline"
                >
                  {{ httpHref(item.domain) }}
                  <ExternalLink class="h-3 w-3" />
                </a>
                <a
                  v-if="!routerMode"
                  :href="`https://${item.domain}${httpsPort()}`"
                  target="_blank"
                  rel="noopener"
                  class="text-xs text-muted-foreground hover:underline"
                >
                  https://{{ item.domain }}{{ httpsPort() }}
                </a>
                <Badge v-if="routerMode && item.port === 8788" variant="success">Telegram QR</Badge>
                <span class="text-xs text-muted-foreground">
                  {{ routerMode ? `→ порт ${item.port}` : `→ 127.0.0.1:${item.port}` }}
                </span>
              </div>
              <div v-if="probes[item.domain]" class="text-xs">
                <Badge :variant="probes[item.domain].status ? 'success' : 'destructive'">
                  {{ probes[item.domain].status || 'нет ответа' }}
                  <template v-if="probes[item.domain].ms != null">· {{ probes[item.domain].ms }} мс</template>
                </Badge>
              </div>
            </div>
            <div class="flex items-center gap-1">
              <OverflowMenu label="Действия с доменом">
                <button
                  type="button"
                  class="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs hover:bg-accent disabled:opacity-50"
                  :disabled="!!probing || !!removing"
                  @click="probe(item.domain)"
                >
                  {{ probing === item.domain ? 'Проверяю…' : 'Проверить' }}
                </button>
                <button
                  type="button"
                  class="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-destructive hover:bg-destructive/10 disabled:opacity-50"
                  :disabled="!!probing || !!removing"
                  @click="removeDomain(item.domain)"
                >
                  <Trash2 class="h-3.5 w-3.5" />
                  Удалить
                </button>
              </OverflowMenu>
            </div>
          </div>
        </li>
      </ul>
      <p v-else class="text-xs text-muted-foreground">Локальные домены не настроены.</p>

      <div v-if="routerMode" class="space-y-1 rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
        <p>
          На NanoPi домены резолвятся в {{ s.router?.settings?.localIp || '192.168.2.254' }} и открываются по HTTP на порту 80.
          Запись с портом 8788 — страница Telegram с QR-кодом; остальные записи проксируются по Host на указанные порты.
        </p>
      </div>

      <div v-if="!routerMode" class="space-y-1 rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
        <p>
          <code>*.localhost</code> браузеры резолвят сами — hosts не нужен.
          Для настоящих имён (например, <code>app.example.com</code>) нужна
          запись <code>127.0.0.1</code> в hosts: нажмите «Применить hosts» и
          подтвердите запрос системы. Всё делается из панели, без терминала.
        </p>
        <div class="flex flex-wrap gap-2">
          <Button size="sm" :loading="applyBusy" @click="applyHosts">
            <ShieldCheck class="h-3.5 w-3.5" />
            Применить hosts
          </Button>
          <Button
            v-if="!isMac()"
            size="sm"
            variant="outline"
            :loading="editBusy"
            @click="editHosts"
          >
            <Pencil class="h-3.5 w-3.5" />
            Редактировать hosts
          </Button>
        </div>
      </div>
    </div>
  </Card>

  <Dialog
    :open="addOpen"
    title="Добавить локальный домен"
    description="Домен будет проксироваться на локальный порт."
    @close="addOpen = false"
  >
    <DomainAddForm
      show-port
      :placeholder="routerMode ? 'panel.lan или ссылка с портом' : 'app.example.com или ссылка с портом'"
      :submit="addDomain"
      :loading="addLoading"
      :disabled="!!removing || applyBusy"
    />
  </Dialog>
</template>
