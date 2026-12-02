# Esquemas JSON do Chico Hub SDK

Cópia dos JSON Schemas do SDK **0.8.0** (`chico-hub-sdk`), usada só pelos testes de validação
(`tests/esquemas.rs`). Não edite: atualize copiando de novo.

- Origem: `/mnt/d/Chico/chico-hub-sdk/schemas/`
- Commit: `67201d4` (`docs: sdk 0.8.0 com adr-0014, changelog e contratos`)
- Arquivos: `screen`, `action`, `alert-event`, `alert-record`, `icon`, `plugin-manifest`
  (`action` referencia `screen` por `$ref`; os demais não têm referência externa).
- O 0.8 traz `Screen.group.order/home/edge/extend`, `section.collapsed/summary` (seção e checklist
  dentro de seção) e, no manifesto, `homeGroup` e `onDemand`.

Observação: o hook de commit do repositório passa o `prettier` nos `.json`, então a formatação dos
arquivos aqui difere da origem (o conteúdo é o mesmo; confira com `jq -S . arquivo`).
