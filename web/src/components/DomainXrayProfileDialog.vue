<script setup>
import { computed, ref, watch } from 'vue'
import { Check, Server } from 'lucide-vue-next'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'

const props = defineProps({
  open: { type: Boolean, default: false },
  domain: { type: String, default: '' },
  configs: { type: Array, default: () => [] },
  pins: { type: Object, default: () => ({}) },
  busy: { type: Boolean, default: false },
})
const emit = defineEmits(['close', 'save'])

const selected = ref('')

const exact = computed(() => props.pins[props.domain] || '')
const validConfigs = computed(() =>
  props.configs.filter((item) => item.valid && item.slug !== 'pool-active'),
)
const activeConfig = computed(() => props.configs.find((item) => item.active) || null)
const effective = computed(() => {
  let current = String(props.domain || '').toLowerCase()
  while (current.includes('.')) {
    if (props.pins[current]) return { domain: current, slug: props.pins[current] }
    current = current.slice(current.indexOf('.') + 1)
  }
  return null
})
const exactConfig = computed(() =>
  props.configs.find((item) => item.slug === exact.value) || null,
)
const effectiveConfig = computed(() =>
  effective.value
    ? props.configs.find((item) => item.slug === effective.value.slug) || null
    : null,
)
const inheritsFromParent = computed(
  () => !!effective.value && effective.value.domain !== props.domain,
)

watch(
  () => [props.open, props.domain, exact.value],
  () => {
    if (props.open) selected.value = exact.value
  },
  { immediate: true },
)

function protocolLabel(protocol) {
  if (protocol === 'shadowsocks') return 'Outline / SS'
  return String(protocol || '').toUpperCase()
}

function save() {
  if (selected.value === exact.value) return
  emit('save', selected.value)
}
</script>

<template>
  <Dialog
    :open="open"
    :title="`Xray-профиль для ${domain}`"
    description="Закреплённый профиль используется для домена и его поддоменов, пока правило «Напрямую» не переопределит его."
    @close="emit('close')"
  >
    <div class="space-y-3" data-testid="domain-xray-profile-dialog">
      <p class="text-xs text-muted-foreground">
        Учитывается самое специфичное закрепление. Например, правило для
        <code class="rounded bg-muted px-1 py-0.5">example.com</code> действует и на
        <code class="rounded bg-muted px-1 py-0.5">a.example.com</code>.
      </p>

      <div
        v-if="inheritsFromParent"
        class="rounded-lg border bg-muted/40 px-3 py-2 text-xs text-muted-foreground"
      >
        Сейчас действует правило для <span class="font-mono">{{ effective.domain }}</span>:
        <span class="font-medium text-foreground">
          {{ effectiveConfig?.name || effective.slug }}
        </span>
        . Отдельное правило для текущего домена имеет приоритет.
      </div>

      <div
        v-if="exact && !exactConfig"
        class="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
      >
        Профиль <span class="font-mono">{{ exact }}</span> удалён или невалиден. Домен будет
        блокироваться, пока вы не выберете другой профиль или не сбросите закрепление.
      </div>

      <div class="max-h-80 space-y-1.5 overflow-auto rounded-lg border p-2">
        <button
          type="button"
          class="flex w-full items-start gap-2 rounded-md border px-3 py-2 text-left text-sm transition-colors"
          :class="selected === '' ? 'border-primary bg-primary/5' : 'border-transparent hover:bg-accent'"
          @click="selected = ''"
        >
          <Server class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
          <span class="min-w-0 flex-1">
            <span class="block font-medium">Без отдельного закрепления</span>
            <span class="block text-xs text-muted-foreground">
              <template v-if="inheritsFromParent">
                Наследуется профиль родительского домена
              </template>
              <template v-else>
                Глобальный профиль
                <template v-if="activeConfig">«{{ activeConfig.name }}»</template>
                или обычный авто-маршрут
              </template>
            </span>
          </span>
          <Check v-if="selected === ''" class="mt-0.5 h-4 w-4 shrink-0 text-primary" />
        </button>

        <button
          v-for="item in validConfigs"
          :key="item.slug"
          type="button"
          class="flex w-full items-start gap-2 rounded-md border px-3 py-2 text-left text-sm transition-colors"
          :class="
            selected === item.slug
              ? 'border-primary bg-primary/5'
              : 'border-transparent hover:bg-accent'
          "
          @click="selected = item.slug"
        >
          <Server class="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
          <span class="min-w-0 flex-1">
            <span class="flex flex-wrap items-center gap-1.5">
              <span class="font-medium">{{ item.name }}</span>
              <Badge v-if="item.active" variant="success">активен</Badge>
              <Badge v-if="item.dynamic" variant="secondary">динамический</Badge>
            </span>
            <span class="block break-all text-xs text-muted-foreground">
              {{ protocolLabel(item.protocol) }} · {{ item.address }}:{{ item.port }}
            </span>
          </span>
          <Check
            v-if="selected === item.slug"
            class="mt-0.5 h-4 w-4 shrink-0 text-primary"
          />
        </button>
      </div>

      <p v-if="!validConfigs.length" class="text-xs text-muted-foreground">
        Нет сохранённых валидных Xray-профилей. Добавьте профиль в разделе «Каналы».
      </p>
    </div>

    <template #footer>
      <Button variant="outline" :disabled="busy" @click="emit('close')">Отмена</Button>
      <Button :loading="busy" :disabled="selected === exact" @click="save">
        Сохранить
      </Button>
    </template>
  </Dialog>
</template>
