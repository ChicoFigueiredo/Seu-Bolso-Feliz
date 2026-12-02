# Esquemas JSON do Chico Hub SDK

Cópia dos JSON Schemas do SDK **0.7.1** (`chico-hub-sdk`), usada só pelos testes de validação
(`tests/esquemas.rs`). Não edite: atualize copiando de novo.

- Origem: `/mnt/d/Chico/chico-hub-sdk/schemas/`
- Commit: `9d053e0b64d9c00eccc1df1442f3fc1e726000fc` (branch `feat/sdk-0-7-1-suggest-for`; a `main`
  do SDK ainda estava no 0.6 quando a cópia foi feita, sem `form`, `durable` nem `list.screenId`)
- Arquivos: `screen`, `action`, `alert-event`, `alert-record`, `icon`, `plugin-manifest`
  (`action` referencia `screen` por `$ref`; os demais não têm referência externa).

Observação: o hook de commit do repositório passa o `prettier` nos `.json`, então a formatação dos
arquivos aqui difere da origem (o conteúdo é o mesmo; confira com `jq -S . arquivo`).
