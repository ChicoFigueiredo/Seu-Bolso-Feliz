//! A escrita no `inventario.sqlite`: as mesmas linhas que `importar-pluggy`,
//! `coletar-pluggy-bruto` e `e3-pluggy` gravavam, numa transação só.
//!
//! Reimportar nunca mexe no que o usuário decidiu (`decidido_por = 'usuario'`).

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Transaction, params};
use serde_json::json;

use crate::classificar::{Movimento, Titular, classificar};
use crate::mapa::{Fatura, Registro};
use crate::{Erro, Resultado};

/// A fonte dos registros.
pub const FONTE: &str = "conexao:pluggy";
/// Quem assina a varredura.
pub const RESPONSAVEL: &str = "sbf-pluggy@1";

/// Abre o inventário que já existe em `<cofre>/inventario.sqlite`.
///
/// # Errors
/// Arquivo ausente ou SQLite.
pub fn abrir(cofre: &Path) -> Resultado<Connection> {
    let caminho = cofre.join("inventario.sqlite");
    if !caminho.is_file() {
        return Err(Erro::Configuracao(
            "o cofre não tem inventario.sqlite".to_owned(),
        ));
    }
    let c = Connection::open_with_flags(
        caminho,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.busy_timeout(sbf_inventario::banco::ESPERA_OCUPADO)?;
    c.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(c)
}

/// O dia (AAAA-MM-DD) em que começou a última coleta inteira feita por aqui.
///
/// # Errors
/// SQLite.
pub fn ultima_coleta_boa(conexao: &Connection) -> Resultado<Option<String>> {
    Ok(conexao.query_row(
        "SELECT substr(max(iniciada_em), 1, 10) FROM varredura
          WHERE fonte_id = ?1 AND responsavel LIKE 'sbf-pluggy@%' AND status = 'concluida'",
        [FONTE],
        |l| l.get(0),
    )?)
}

/// O que a escrita fez.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Contagem {
    pub novos: u64,
    pub repetidos: u64,
    pub faturas: u64,
    pub parcelas: u64,
    pub contrapartes: u64,
    /// Linhas cujo tipo ou fornecedor a classificação mudou.
    pub classificados: u64,
    /// Valores gravados na moeda estrangeira que passaram à da conta.
    pub convertidos: u64,
}

/// O que gravar.
#[derive(Debug)]
pub struct Lote<'a> {
    pub registros: &'a [Registro],
    pub faturas: &'a [Fatura],
    /// Sem data ou valor.
    pub erros: u64,
    pub desde: &'a str,
    pub hoje: &'a str,
    /// Alguma conexão ficou pela metade.
    pub interrompida: bool,
    /// Pasta do bruto, relativa ao cofre.
    pub pasta: Option<&'a str>,
}

fn garantir_ciclo(t: &Transaction<'_>, ciclo: &str) -> Resultado<()> {
    // O ciclo AAAA-MM vai do dia 20 ao dia 19 do mês seguinte.
    t.execute(
        "INSERT OR IGNORE INTO ciclo (id, inicio, fim)
         VALUES (?1, ?1 || '-20', date(?1 || '-19', '+1 month'))",
        [ciclo],
    )?;
    Ok(())
}

fn decidido_pelo_usuario(conexao: &Connection) -> Resultado<&'static str> {
    let tem: bool = conexao.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('registro') WHERE name = 'decidido_por'",
        [],
        |l| l.get(0),
    )?;
    Ok(if tem {
        "(registro.decidido_por IS 'usuario')"
    } else {
        "0"
    })
}

/// Grava o registro (ou atualiza o que dá) e devolve o id e se é novo.
fn gravar_registro(t: &Transaction<'_>, r: &Registro, usuario: &str) -> Resultado<(i64, bool)> {
    let id: Option<i64> = t
        .query_row(
            "SELECT id FROM registro WHERE external_ref = ?1",
            [&r.external_ref],
            |l| l.get(0),
        )
        .optional()?;
    let Some(id) = id else {
        garantir_ciclo(t, &r.ciclo)?;
        t.execute(
            "INSERT INTO registro (external_ref, fonte_id, tipo, data, data_tipo, ciclo_id,
               valor_centavos, descricao_original, supplier_name_raw, categoria_provavel,
               conta_provavel, confianca, extraido_por, estado)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1.0, 'pluggy-sync', 'extraido')",
            params![
                r.external_ref,
                FONTE,
                r.tipo,
                r.data,
                r.data_tipo,
                r.ciclo,
                r.valor_centavos,
                r.descricao,
                r.fornecedor,
                r.categoria,
                r.conta,
            ],
        )?;
        return Ok((t.last_insert_rowid(), true));
    };
    t.execute(
        &format!("UPDATE registro SET categoria_provavel = ?1 WHERE id = ?2 AND NOT {usuario}"),
        params![r.categoria, id],
    )?;
    Ok((id, false))
}

/// O registro guardado com o número da moeda estrangeira passa a valer o convertido. Só
/// quando o guardado é exatamente o original: outro número é correção de alguém.
fn converter(t: &Transaction<'_>, id: i64, r: &Registro) -> Resultado<bool> {
    let Some(o) = &r.original else {
        return Ok(false);
    };
    let guardado: Option<i64> = t.query_row(
        "SELECT valor_centavos FROM registro WHERE id = ?1",
        [id],
        |l| l.get(0),
    )?;
    if guardado != Some(o.valor_centavos) {
        return Ok(false);
    }
    let motivo = format!(
        "valor na moeda da conta; a fonte dizia {} {}.{:02}",
        o.moeda,
        o.valor_centavos.abs() / 100,
        o.valor_centavos.abs() % 100
    );
    sbf_inventario::decisao::corrigir_valor_extraido(t, id, r.valor_centavos, RESPONSAVEL, &motivo)
        .map_err(|e| Erro::Configuracao(e.to_string()))
}

/// Corrige, pelos registros relidos do bruto, os valores já gravados em moeda estrangeira,
/// com as parcelas. Não cria registro. Com `simular`, desfaz no fim.
///
/// # Errors
/// SQLite.
pub fn corrigir_moeda(
    conexao: &mut Connection,
    registros: &[Registro],
    simular: bool,
) -> Resultado<u64> {
    let t = conexao.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut convertidos = 0;
    for r in registros.iter().filter(|r| r.original.is_some()) {
        let id: Option<i64> = t
            .query_row(
                "SELECT id FROM registro WHERE external_ref = ?1",
                [&r.external_ref],
                |l| l.get(0),
            )
            .optional()?;
        if let Some(id) = id
            && converter(&t, id, r)?
        {
            convertidos += 1;
            gravar_parcela(&t, id, r)?;
        }
    }
    if simular {
        t.rollback()?;
    } else {
        t.commit()?;
    }
    Ok(convertidos)
}

/// Troca a parcela do registro, se mudou.
fn gravar_parcela(t: &Transaction<'_>, id: i64, r: &Registro) -> Resultado<bool> {
    let Some(p) = &r.parcela else {
        return Ok(false);
    };
    let igual: bool = t.query_row(
        "SELECT count(*) = 1 AND sum(descricao_original IS ?2 AND valor_centavos IS ?3
                AND parcela_numero IS ?4 AND parcela_total IS ?5) = 1
           FROM sub_registro WHERE registro_id = ?1 AND tipo = 'parcela'",
        params![id, p.descricao, p.valor_centavos, p.numero, p.total],
        |l| Ok(l.get::<_, Option<bool>>(0)?.unwrap_or(false)),
    )?;
    if !igual {
        t.execute(
            "DELETE FROM sub_registro WHERE registro_id = ?1 AND tipo = 'parcela'",
            [id],
        )?;
        t.execute(
            "INSERT INTO sub_registro (registro_id, tipo, descricao_original, valor_centavos,
               parcela_numero, parcela_total, confianca)
             VALUES (?1, 'parcela', ?2, ?3, ?4, ?5, 1.0)",
            params![id, p.descricao, p.valor_centavos, p.numero, p.total],
        )?;
    }
    Ok(true)
}

/// Separa movimento entre contas do gasto, partindo sempre do tipo original.
fn reclassificar(
    t: &Transaction<'_>,
    id: i64,
    titular: &Titular,
    usuario: &str,
) -> Resultado<bool> {
    let linha = t
        .query_row(
            &format!(
                "SELECT descricao_original,
                        coalesce(nullif(supplier_name_raw, ''), contraparte),
                        coalesce(tipo_original, tipo), tipo, valor_centavos,
                        fornecedor_normalizado
                   FROM registro WHERE id = ?1 AND tipo <> 'fatura_cartao' AND NOT {usuario}"
            ),
            [id],
            |l| {
                Ok((
                    l.get::<_, Option<String>>(0)?,
                    l.get::<_, Option<String>>(1)?,
                    l.get::<_, String>(2)?,
                    l.get::<_, String>(3)?,
                    l.get::<_, i64>(4)?,
                    l.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((descricao, fornecedor, original, atual, valor, gravado)) = linha else {
        return Ok(false);
    };
    let c = classificar(
        Movimento {
            descricao: descricao.as_deref(),
            fornecedor: fornecedor.as_deref(),
            valor_centavos: valor,
        },
        titular,
    );
    // O que já foi reconhecido como movimento entre contas próprias não volta a ser receita ou
    // gasto só porque o nome que veio no extrato não é conhecido.
    let tipo = match c.tipo {
        None if atual == "transferencia_interna" => return Ok(false),
        None => original.clone(),
        Some(t) => t.to_owned(),
    };
    if tipo == atual && c.fornecedor == gravado {
        return Ok(false);
    }
    t.execute(
        "UPDATE registro SET tipo = ?1, tipo_original = coalesce(tipo_original, ?2),
           fornecedor_normalizado = ?3 WHERE id = ?4",
        params![tipo, original, c.fornecedor, id],
    )?;
    Ok(true)
}

/// A descrição e a contraparte do que já é transferência interna.
fn transferencias_internas(t: &Transaction<'_>) -> Resultado<Vec<(String, String)>> {
    let mut q = t.prepare(
        "SELECT coalesce(descricao_original, ''),
                coalesce(nullif(supplier_name_raw, ''), contraparte, '')
           FROM registro
          WHERE external_ref LIKE 'pluggy:%' AND tipo = 'transferencia_interna'",
    )?;
    let linhas = q
        .query_map([], |l| Ok((l.get(0)?, l.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(linhas)
}

/// Classifica os registros do lote, aprendendo antes os apelidos do titular. Repete enquanto
/// a própria rodada ensinar um nome novo, para a seguinte não ter o que mudar.
fn classificar_o_lote(
    t: &Transaction<'_>,
    ids: &[i64],
    titular: &mut Titular,
    usuario: &str,
) -> Resultado<u64> {
    let mut mudados = HashSet::new();
    let mut primeira = true;
    loop {
        let internas = transferencias_internas(t)?;
        let aprendeu = titular.aprender(internas.iter().map(|(d, f)| (d.as_str(), f.as_str())));
        if !primeira && !aprendeu {
            return Ok(mudados.len() as u64);
        }
        primeira = false;
        for &id in ids {
            if reclassificar(t, id, titular, usuario)? {
                mudados.insert(id);
            }
        }
    }
}

/// Grava o lote e a varredura numa transação. Com `simular`, desfaz no fim: as contagens
/// são as de verdade e nada muda.
///
/// # Errors
/// SQLite.
pub fn gravar(
    conexao: &mut Connection,
    lote: &Lote<'_>,
    titular: &mut Titular,
    simular: bool,
) -> Resultado<Contagem> {
    let usuario = decidido_pelo_usuario(conexao)?;
    let t = conexao.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    t.execute(
        "INSERT OR IGNORE INTO fonte (id, tipo, descricao)
         VALUES (?1, 'conexao', 'Pluggy (Open Finance)')",
        [FONTE],
    )?;
    let mut c = Contagem::default();
    let mut ids = Vec::with_capacity(lote.registros.len());
    for r in lote.registros {
        let (id, novo) = gravar_registro(&t, r, usuario)?;
        if novo {
            c.novos += 1;
        } else {
            c.repetidos += 1;
            c.convertidos += u64::from(converter(&t, id, r)?);
        }
        // Quem pagou, parcela e CNPJ valem para o registro novo e para o antigo.
        t.execute(
            "UPDATE registro SET contraparte = ?1, contraparte_doc = ?2, data_compra = ?3,
               merchant_cnpj = ?4, fatura_ref = ?5 WHERE id = ?6",
            params![
                r.contraparte,
                r.contraparte_doc,
                r.data_compra,
                r.merchant_cnpj,
                r.fatura_ref,
                id
            ],
        )?;
        c.contrapartes += u64::from(r.contraparte.is_some());
        c.parcelas += u64::from(gravar_parcela(&t, id, r)?);
        ids.push(id);
    }
    c.classificados = classificar_o_lote(&t, &ids, titular, usuario)?;
    for f in lote.faturas {
        garantir_ciclo(&t, &f.ciclo)?;
        t.execute(
            &format!(
                "INSERT INTO registro (external_ref, fonte_id, tipo, data, data_tipo, ciclo_id,
                   valor_centavos, descricao_original, conta_provavel, confianca, extraido_por,
                   estado)
                 VALUES (?1, ?2, 'fatura_cartao', ?3, 'vencimento', ?4, ?5, ?6, ?7, 1.0,
                         'pluggy-bruto', 'extraido')
                 ON CONFLICT (external_ref) DO UPDATE SET valor_centavos = excluded.valor_centavos,
                   data = excluded.data, ciclo_id = excluded.ciclo_id WHERE NOT {usuario}"
            ),
            params![
                f.external_ref,
                FONTE,
                f.data,
                f.ciclo,
                f.valor_centavos,
                f.descricao,
                f.conta
            ],
        )?;
        c.faturas += 1;
    }
    let resumo = json!({
        "transacoes": lote.registros.len(),
        "novas": c.novos,
        "comContraparte": c.contrapartes,
        "parcelas": c.parcelas,
        "faturas": c.faturas,
        "alterados": c.classificados,
        "convertidos": c.convertidos,
        "pasta": lote.pasta,
    });
    let numero = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    t.execute(
        "INSERT INTO varredura (fonte_id, etapa, escopo, responsavel, status, concluida_em,
           vistos, novos, repetidos, erros, resumo)
         VALUES (?1, 'E2', ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?5, ?6, ?7, ?8, ?9)",
        params![
            FONTE,
            format!("api bruto {} a {}", lote.desde, lote.hoje),
            RESPONSAVEL,
            if lote.interrompida {
                "interrompida"
            } else {
                "concluida"
            },
            numero(lote.registros.len() as u64 + lote.erros),
            numero(c.novos),
            numero(c.repetidos),
            numero(lote.erros),
            resumo.to_string(),
        ],
    )?;
    if simular {
        t.rollback()?;
    } else {
        t.commit()?;
    }
    Ok(c)
}
