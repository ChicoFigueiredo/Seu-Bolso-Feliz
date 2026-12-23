//! O bruto em `<cofre>/entrada/pluggy/bruto-<data>/`: `contas.jsonl`, `transacoes.jsonl`,
//! `faturas.jsonl` e `emprestimos-investimentos.json`. Uma segunda coleta no mesmo dia
//! **acrescenta** por id (a janela dela é menor) e cada arquivo é trocado por renomeação.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::Resultado;

/// Escreve por temporário e renomeação, só o dono lê.
///
/// # Errors
/// Disco.
pub fn escrever(caminho: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut tmp = caminho.as_os_str().to_owned();
    tmp.push(format!(".tmp{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let escrita = (|| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, caminho)
    })();
    if escrita.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    escrita
}

fn ler_linhas(arquivo: &Path) -> Vec<Value> {
    std::fs::read_to_string(arquivo)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// As linhas novas substituem as de mesmo `id`; as outras ficam, na ordem em que chegaram.
fn juntar(velhas: Vec<Value>, novas: &[Value]) -> Vec<Value> {
    let mut posicao: HashMap<String, usize> = HashMap::new();
    let mut saida: Vec<Value> = Vec::new();
    for v in velhas.into_iter().chain(novas.iter().cloned()) {
        match v.get("id").and_then(Value::as_str).map(str::to_owned) {
            Some(id) => match posicao.get(&id) {
                Some(&i) => saida[i] = v,
                None => {
                    posicao.insert(id, saida.len());
                    saida.push(v);
                }
            },
            None => saida.push(v),
        }
    }
    saida
}

/// O que uma coleta guarda.
#[derive(Debug, Default)]
pub struct Bruto {
    pub contas: Vec<Value>,
    pub transacoes: Vec<Value>,
    pub faturas: Vec<Value>,
    /// `loans:<item>`, `investments:<item>`, `bills:<conta>`.
    pub extras: Map<String, Value>,
}

/// Guarda o bruto do dia `hoje` e devolve a pasta, relativa ao cofre.
///
/// # Errors
/// Disco.
pub fn guardar(cofre: &Path, hoje: &str, bruto: &Bruto) -> Resultado<String> {
    let relativa = format!("entrada/pluggy/bruto-{hoje}");
    let pasta = cofre.join(&relativa);
    let mut criar = std::fs::DirBuilder::new();
    criar.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        criar.mode(0o700);
    }
    criar.create(&pasta)?;
    for (nome, novas) in [
        ("contas.jsonl", &bruto.contas),
        ("transacoes.jsonl", &bruto.transacoes),
        ("faturas.jsonl", &bruto.faturas),
    ] {
        let arquivo = pasta.join(nome);
        let linhas: Vec<String> = juntar(ler_linhas(&arquivo), novas)
            .iter()
            .map(Value::to_string)
            .collect();
        escrever(&arquivo, linhas.join("\n").as_bytes())?;
    }
    let arquivo = pasta.join("emprestimos-investimentos.json");
    let mut extras: Map<String, Value> = std::fs::read_to_string(&arquivo)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    extras.extend(bruto.extras.clone());
    escrever(&arquivo, Value::Object(extras).to_string().as_bytes())?;
    Ok(relativa)
}

/// As transações de todos os brutos do cofre, cada id uma vez, na versão mais recente.
#[must_use]
pub fn transacoes_guardadas(cofre: &Path) -> Vec<Value> {
    let Ok(entradas) = std::fs::read_dir(cofre.join("entrada/pluggy")) else {
        return Vec::new();
    };
    let mut pastas: Vec<PathBuf> = entradas
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("bruto-"))
        .map(|e| e.path())
        .collect();
    pastas.sort();
    pastas.iter().fold(Vec::new(), |todas, p| {
        juntar(todas, &ler_linhas(&p.join("transacoes.jsonl")))
    })
}

/// As linhas do `contas.jsonl` mais recente do cofre.
#[must_use]
pub fn contas_mais_recentes(cofre: &Path) -> Option<Vec<Value>> {
    let entradas = std::fs::read_dir(cofre.join("entrada/pluggy")).ok()?;
    let mut pastas: Vec<PathBuf> = entradas
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("bruto-"))
        .map(|e| e.path())
        .filter(|p| p.join("contas.jsonl").is_file())
        .collect();
    pastas.sort();
    pastas.pop().map(|p| ler_linhas(&p.join("contas.jsonl")))
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_segunda_coleta_do_dia_acrescenta_por_id_sem_sobrar_temporario() {
        let d = tempfile::tempdir().expect("cofre");
        let um = Bruto {
            transacoes: vec![json!({"id":"a","v":1}), json!({"id":"b","v":1})],
            ..Bruto::default()
        };
        let dois = Bruto {
            transacoes: vec![json!({"id":"b","v":2}), json!({"id":"c","v":2})],
            ..Bruto::default()
        };
        guardar(d.path(), "2026-03-01", &um).expect("um");
        let p = d
            .path()
            .join(guardar(d.path(), "2026-03-01", &dois).expect("dois"));
        let linhas = ler_linhas(&p.join("transacoes.jsonl"));
        let lidas: Vec<(&str, i64)> = linhas
            .iter()
            .map(|l| (l["id"].as_str().unwrap_or(""), l["v"].as_i64().unwrap_or(0)))
            .collect();
        assert_eq!(lidas, [("a", 1), ("b", 2), ("c", 2)]);
        assert_eq!(std::fs::read_dir(&p).expect("pasta").count(), 4);
    }
}
