//! A coleta da Pluggy (spec 19, F1). Porte dos scripts Bun `importar-pluggy`,
//! `coletar-pluggy-bruto` e `e3-pluggy` numa passada só, sem o Neon: os ids das conexões vêm de
//! `pluggy.json` e tudo sai direto da API, que é **só de leitura** aqui.
//!
//! | Módulo | O que faz |
//! |---|---|
//! | [`api`] | a API da Pluggy (trait e o cliente HTTP) |
//! | [`credenciais`] | client id e secret: chaveiro, depois ambiente |
//! | [`config`] | `pluggy.json`, na pasta de dados: conexões e nomes do titular |
//! | [`mapa`] | do objeto bruto ao registro, à parcela e à fatura |
//! | [`classificar`] | o que é gasto e o que é dinheiro andando entre contas próprias |
//! | [`bruto`] | o bruto em `<cofre>/entrada/pluggy/bruto-<data>/` |
//! | [`gravar`] | a escrita no `inventario.sqlite` |
//! | [`coleta`] | o passo inteiro |
//!
//! Por que não o cliente do `sbf-coletor`: ele devolve a transação já reduzida (sem quem pagou,
//! parcela, CNPJ nem fatura), não lê faturas, empréstimos nem conexões, e o crate puxa o
//! Postgres.

pub mod api;
pub mod bruto;
pub mod classificar;
pub mod coleta;
pub mod config;
pub mod credenciais;
pub mod erro;
pub mod gravar;
pub mod mapa;

pub use erro::{Erro, Resultado};
