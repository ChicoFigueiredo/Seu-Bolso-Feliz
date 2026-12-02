//! A ordem de prioridade do controle mensal (D12), num lugar só: a janela e o Chico Hub a usam.
//!
//! O grupo vale pela sua `posicao`; o subgrupo, pela menor `posicao` de suas linhas; a linha, por
//! `posicao`, vencimento e nome. Grupo que não está na lista de grupos vai para o fim, sem perder
//! linha.

use crate::{Grupo, Ocorrencia};

/// As linhas de um subgrupo, na ordem de prioridade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgrupoOrdenado {
    /// `None`: as linhas do grupo que não têm subgrupo.
    pub nome: Option<String>,
    /// As linhas, por `posicao`, vencimento e nome.
    pub linhas: Vec<Ocorrencia>,
}

/// Um grupo com os subgrupos na ordem de prioridade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrupoOrdenado {
    /// O nome do grupo.
    pub nome: String,
    /// A posição do grupo (`i64::MAX` se o grupo não está na lista).
    pub posicao: i64,
    /// Os subgrupos, pela menor posição de suas linhas.
    pub subgrupos: Vec<SubgrupoOrdenado>,
}

impl GrupoOrdenado {
    /// Todas as linhas do grupo, subgrupo por subgrupo.
    pub fn linhas(&self) -> impl Iterator<Item = &Ocorrencia> {
        self.subgrupos.iter().flat_map(|s| s.linhas.iter())
    }
}

/// Agrupa as `linhas` em grupo → subgrupo → linha, na ordem de prioridade.
#[must_use]
pub fn agrupar_por_prioridade(grupos: &[Grupo], linhas: &[Ocorrencia]) -> Vec<GrupoOrdenado> {
    let posicao_do_grupo = |nome: &str| {
        grupos
            .iter()
            .find(|g| g.nome == nome)
            .map_or(i64::MAX, |g| g.posicao)
    };
    let mut out: Vec<GrupoOrdenado> = Vec::new();
    for o in linhas {
        let i = if let Some(i) = out.iter().position(|g| g.nome == o.grupo) {
            i
        } else {
            out.push(GrupoOrdenado {
                nome: o.grupo.clone(),
                posicao: posicao_do_grupo(&o.grupo),
                subgrupos: Vec::new(),
            });
            out.len() - 1
        };
        let g = &mut out[i];
        let j = if let Some(j) = g.subgrupos.iter().position(|s| s.nome == o.subgrupo) {
            j
        } else {
            g.subgrupos.push(SubgrupoOrdenado {
                nome: o.subgrupo.clone(),
                linhas: Vec::new(),
            });
            g.subgrupos.len() - 1
        };
        g.subgrupos[j].linhas.push(o.clone());
    }
    let chave_da_linha = |o: &Ocorrencia| (o.posicao, o.vencimento, o.nome.clone());
    for g in &mut out {
        for s in &mut g.subgrupos {
            s.linhas.sort_by_key(chave_da_linha);
        }
        // O subgrupo vale pela sua linha mais prioritária.
        g.subgrupos
            .sort_by_key(|s| s.linhas.first().map(|o| o.posicao));
    }
    out.sort_by(|a, b| a.posicao.cmp(&b.posicao).then(a.nome.cmp(&b.nome)));
    out
}
