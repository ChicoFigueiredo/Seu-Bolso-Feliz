//! A edição do vigia do banco na própria frase da Prova (spec 19 §2): "Procuro um débito
//! para X entre R$ … e R$ … na conta …". Modelo puro: o que a tela mostra e a alteração que
//! sai dele, sem gravar nada inválido.

use sbf_planejamento::{
    Alteracao, Centavos, EstadoDoVigia, Faixa, IdOcorrencia, Procura, Quem, Vigia,
};

/// Por onde o vigia reconhece quem recebe (ou paga).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipoDeQuem {
    Nome,
    Documento,
    Texto,
}

impl TipoDeQuem {
    pub const TODOS: [TipoDeQuem; 3] = [Self::Nome, Self::Documento, Self::Texto];

    pub fn rotulo(self) -> &'static str {
        match self {
            Self::Nome => "nome",
            Self::Documento => "CPF ou CNPJ",
            Self::Texto => "texto no extrato",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormularioDoVigia {
    /// A ocorrência da Prova: o que se salva vale da competência dela em diante.
    pub ocorrencia: IdOcorrencia,
    pub entrada: bool,
    pub tipo: TipoDeQuem,
    pub quem: String,
    pub minimo: String,
    pub maximo: String,
    /// A conta do extrato; `None` é qualquer conta.
    pub conta: Option<String>,
    /// Por que não salvou.
    pub erro: Option<String>,
    /// A lista que vale hoje: os outros vigias dela ficam.
    vigentes: Vec<Vigia>,
    /// O vigia do banco que está sendo ajustado; `None` cria um.
    atual: Option<Vigia>,
    /// Tipo e texto como abriram: sem mexer neles, o `Quem` original fica inteiro.
    aberto_como: (TipoDeQuem, String),
}

fn numero(c: Centavos) -> String {
    crate::ciclo::reais(c).replace("R$", "").trim().to_owned()
}

fn lido(t: &str) -> Option<i64> {
    crate::janela::centavos_de(t.trim()).filter(|_| !t.trim().is_empty())
}

impl FormularioDoVigia {
    /// Abre com o vigia que já existe; sem ele, com a sugestão do histórico; sem histórico,
    /// com o fornecedor e 10% (ou R$ 5) em volta do valor.
    pub fn abrir(
        ocorrencia: IdOcorrencia,
        entrada: bool,
        vigentes: &[Vigia],
        sugestao: Option<&Vigia>,
        fornecedor: &str,
        valor: Option<Centavos>,
    ) -> Self {
        let banco = |v: &&Vigia| matches!(v.procura, Procura::Banco { .. });
        let atual = vigentes
            .iter()
            .filter(banco)
            .find(|v| v.estado == EstadoDoVigia::Ativo)
            .or_else(|| vigentes.iter().find(banco))
            .cloned();
        let partida = atual.as_ref().or(sugestao);
        let (tipo, quem, conta) = match partida.map(|v| &v.procura) {
            Some(Procura::Banco { conta, quem }) => {
                let (tipo, texto) = if let Some(n) = &quem.nome {
                    (TipoDeQuem::Nome, n.clone())
                } else if let Some(t) = &quem.texto {
                    (TipoDeQuem::Texto, t.clone())
                } else {
                    (TipoDeQuem::Documento, quem.doc.clone().unwrap_or_default())
                };
                (tipo, texto, conta.clone())
            }
            _ => (TipoDeQuem::Nome, fornecedor.to_owned(), None),
        };
        let faixa = partida.and_then(|v| v.faixa).or_else(|| {
            let v = valor?.0.abs();
            let folga = (v / 10).max(500);
            (v > 0).then(|| Faixa {
                de: Centavos((v - folga).max(1)),
                ate: Centavos(v + folga),
            })
        });
        Self {
            ocorrencia,
            entrada,
            tipo,
            aberto_como: (tipo, quem.clone()),
            quem,
            minimo: faixa.map_or_else(String::new, |f| numero(f.de)),
            maximo: faixa.map_or_else(String::new, |f| numero(f.ate)),
            conta,
            erro: None,
            vigentes: vigentes.to_vec(),
            atual,
        }
    }

    /// Ainda não há vigia do banco: salvar cria um.
    pub fn novo(&self) -> bool {
        self.atual.is_none()
    }

    fn quem_procurado(&self) -> Result<Quem, String> {
        if let Some(Procura::Banco { quem, .. }) = self.atual.as_ref().map(|v| &v.procura)
            && (self.tipo, self.quem.as_str()) == (self.aberto_como.0, self.aberto_como.1.as_str())
        {
            return Ok(quem.clone());
        }
        let texto = self.quem.trim();
        if texto.is_empty() {
            return Err("Diga quem o vigia procura.".to_owned());
        }
        let mut quem = Quem::default();
        match self.tipo {
            TipoDeQuem::Nome => quem.nome = Some(texto.to_owned()),
            TipoDeQuem::Texto => quem.texto = Some(texto.to_owned()),
            TipoDeQuem::Documento => {
                let digitos: String = texto.chars().filter(char::is_ascii_digit).collect();
                if !matches!(digitos.len(), 11 | 14) {
                    return Err("O CPF tem 11 dígitos e o CNPJ, 14.".to_owned());
                }
                quem.doc = Some(digitos);
            }
        }
        Ok(quem)
    }

    /// A alteração que grava o vigia, ativo.
    ///
    /// # Errors
    /// A frase que a tela mostra; nada é gravado.
    pub fn alteracao(&self) -> Result<Alteracao, String> {
        let quem = self.quem_procurado()?;
        let (Some(de), Some(ate)) = (lido(&self.minimo), lido(&self.maximo)) else {
            return Err("Escreva os dois valores, como 295,00.".to_owned());
        };
        if de <= 0 {
            return Err("O mínimo precisa ser maior que zero.".to_owned());
        }
        if ate < de {
            return Err("O máximo precisa ser maior que o mínimo.".to_owned());
        }
        let vigia = Vigia {
            id: self
                .atual
                .as_ref()
                .map_or_else(String::new, |v| v.id.clone()),
            estado: EstadoDoVigia::Ativo,
            procura: Procura::Banco {
                conta: self.conta.clone(),
                quem,
            },
            faixa: Some(Faixa {
                de: Centavos(de),
                ate: Centavos(ate),
            }),
        };
        if let Some(motivo) = vigia.motivo_de_invalidez() {
            return Err(format!("Não dá para salvar: {motivo}."));
        }
        let mut vigias = self.vigentes.clone();
        match self
            .atual
            .as_ref()
            .and_then(|a| vigias.iter().position(|v| v.id == a.id))
        {
            Some(i) => vigias[i] = vigia,
            None => vigias.push(vigia),
        }
        Ok(Alteracao::DefinirVigias {
            recorrente: self.ocorrencia.recorrente.clone(),
            desde: self.ocorrencia.competencia,
            vigias: Some(vigias),
        })
    }
}

#[cfg(test)]
mod testes {
    use sbf_planejamento::Competencia;

    use super::*;

    fn ocorrencia() -> IdOcorrencia {
        IdOcorrencia {
            recorrente: "rec_x".into(),
            competencia: Competencia { ano: 2026, mes: 12 },
            parcela: None,
        }
    }

    fn vigia(id: &str, procura: Procura) -> Vigia {
        Vigia {
            id: id.into(),
            estado: EstadoDoVigia::Ativo,
            procura,
            faixa: Some(Faixa {
                de: Centavos(29_500),
                ate: Centavos(34_100),
            }),
        }
    }

    fn do_banco() -> Vigia {
        vigia(
            "vig_b",
            Procura::Banco {
                conta: Some("conta-1".into()),
                quem: Quem {
                    nome: Some("Luz Exemplo".into()),
                    doc: Some("12345678000199".into()),
                    ..Quem::default()
                },
            },
        )
    }

    fn lista(a: Alteracao) -> Vec<Vigia> {
        match a {
            Alteracao::DefinirVigias { vigias, .. } => vigias.expect("lista"),
            outra => panic!("{outra:?}"),
        }
    }

    #[test]
    fn mudar_so_a_faixa_mantem_quem_e_os_outros_vigias() {
        let doc = vigia(
            "vig_d",
            Procura::Documento {
                tipo: None,
                quem: Quem {
                    nome: Some("Luz Exemplo".into()),
                    ..Quem::default()
                },
            },
        );
        let mut f = FormularioDoVigia::abrir(
            ocorrencia(),
            false,
            &[do_banco(), doc.clone()],
            None,
            "outro",
            None,
        );
        assert!(!f.novo());
        assert_eq!((f.minimo.as_str(), f.maximo.as_str()), ("295,00", "341,00"));
        f.maximo = "440".into();
        let v = lista(f.alteracao().expect("alteração"));
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].id, "vig_b");
        assert_eq!(v[0].faixa.map(|f| f.ate), Some(Centavos(44_000)));
        assert_eq!(v[0].procura, do_banco().procura, "o documento não se perde");
        assert_eq!(v[1], doc);
    }

    #[test]
    fn nao_salva_faixa_ao_contrario_nem_documento_curto() {
        let mut f = FormularioDoVigia::abrir(ocorrencia(), false, &[do_banco()], None, "x", None);
        f.maximo = "200,00".into();
        assert_eq!(
            f.alteracao().unwrap_err(),
            "O máximo precisa ser maior que o mínimo."
        );
        f.maximo = "abc".into();
        assert!(f.alteracao().is_err());
        f.maximo = "300".into();
        f.minimo = "0".into();
        assert!(f.alteracao().is_err());
        f.minimo = "100".into();
        f.tipo = TipoDeQuem::Documento;
        f.quem = "123".into();
        assert!(f.alteracao().unwrap_err().contains("11 dígitos"));
        f.quem = "  ".into();
        f.tipo = TipoDeQuem::Nome;
        assert!(f.alteracao().is_err());
    }

    #[test]
    fn sem_vigia_parte_do_fornecedor_e_do_valor_e_cria_um() {
        let f = FormularioDoVigia::abrir(
            ocorrencia(),
            false,
            &[],
            None,
            "Academia Exemplo",
            Some(Centavos(2_000)),
        );
        assert!(f.novo());
        assert_eq!((f.minimo.as_str(), f.maximo.as_str()), ("15,00", "25,00"));
        let v = lista(f.alteracao().expect("alteração"));
        assert_eq!(v.len(), 1);
        assert!(v[0].id.is_empty(), "quem grava dá o id");
        assert_eq!(
            v[0].procura.quem().nome.as_deref(),
            Some("Academia Exemplo")
        );
    }

    #[test]
    fn a_sugestao_do_historico_vem_antes_do_fornecedor() {
        let sugestao = vigia(
            "vig_s",
            Procura::Banco {
                conta: Some("conta-9".into()),
                quem: Quem {
                    texto: Some("ACADEMIA".into()),
                    ..Quem::default()
                },
            },
        );
        let f = FormularioDoVigia::abrir(
            ocorrencia(),
            false,
            &[],
            Some(&sugestao),
            "Academia Exemplo",
            None,
        );
        assert!(f.novo());
        assert_eq!(f.tipo, TipoDeQuem::Texto);
        assert_eq!(f.quem, "ACADEMIA");
        assert_eq!(f.conta.as_deref(), Some("conta-9"));
    }
}
